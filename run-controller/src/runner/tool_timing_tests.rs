use super::*;
use proptest::prelude::*;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use tracing::{
    Event, Metadata, Subscriber,
    field::{Field, Visit},
    span,
};

#[derive(Clone, Default)]
struct Capture {
    events: Arc<Mutex<Vec<String>>>,
    next: Arc<AtomicU64>,
    spans: Arc<
        Mutex<
            std::collections::BTreeMap<
                u64,
                (&'static Metadata<'static>, String),
            >,
        >,
    >,
    entered: Arc<Mutex<Vec<u64>>>,
}

#[derive(Default)]
struct Fields(String);
impl Visit for Fields {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        use std::fmt::Write;
        write!(&mut self.0, "{}={value:?};", field.name()).unwrap();
    }
}
impl Subscriber for Capture {
    fn enabled(&self, _: &Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, attributes: &span::Attributes<'_>) -> span::Id {
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let mut fields = Fields::default();
        attributes.record(&mut fields);
        self.spans
            .lock()
            .unwrap()
            .insert(id, (attributes.metadata(), fields.0));
        span::Id::from_u64(id)
    }
    fn record(&self, id: &span::Id, record: &span::Record<'_>) {
        let mut fields = Fields::default();
        record.record(&mut fields);
        self.spans
            .lock()
            .unwrap()
            .get_mut(&id.into_u64())
            .unwrap()
            .1
            .push_str(&fields.0);
    }
    fn record_follows_from(&self, _: &span::Id, _: &span::Id) {}
    fn event(&self, event: &Event<'_>) {
        let mut fields = Fields::default();
        event.record(&mut fields);
        let parent = event.parent().map(span::Id::into_u64).or_else(|| {
            event
                .is_contextual()
                .then(|| self.entered.lock().unwrap().last().copied())
                .flatten()
        });
        if let Some(parent) = parent {
            let spans = self.spans.lock().unwrap();
            fields.0.push_str("span:");
            fields.0.push_str(&spans[&parent].1);
        }
        self.events.lock().unwrap().push(fields.0);
    }
    fn enter(&self, id: &span::Id) {
        self.entered.lock().unwrap().push(id.into_u64());
    }
    fn exit(&self, id: &span::Id) {
        assert_eq!(self.entered.lock().unwrap().pop(), Some(id.into_u64()));
    }
    fn current_span(&self) -> tracing_core::span::Current {
        let Some(id) = self.entered.lock().unwrap().last().copied() else {
            return tracing_core::span::Current::none();
        };
        tracing_core::span::Current::new(
            span::Id::from_u64(id),
            self.spans.lock().unwrap()[&id].0,
        )
    }
}

fn run_capture(work: impl Future<Output = ()>) -> Vec<String> {
    let capture = Capture::default();
    let events = capture.events.clone();
    tracing::subscriber::with_default(capture, || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(work);
    });
    Arc::try_unwrap(events).unwrap().into_inner().unwrap()
}

#[test]
fn production_batch_preserves_parallel_results_and_correlates_stages() {
    production_batch(true);
}

#[test]
fn production_batch_without_manage_rejects_before_tool_execution() {
    production_batch(false);
}

fn production_batch(manage: bool) {
    use crate::*;
    use serde_json::json;
    use std::{
        cell::{Cell, RefCell},
        collections::{BTreeMap, VecDeque},
        rc::Rc,
    };
    struct Rendezvous(Rc<Cell<usize>>, Rc<tokio::sync::Notify>);
    impl Tool for Rendezvous {
        fn execute(
            &self,
            _: ToolContext,
            arguments: serde_json::Value,
        ) -> LocalFuture<Result<serde_json::Value>> {
            let (count, notify) = (self.0.clone(), self.1.clone());
            Box::pin(async move {
                count.set(count.get() + 1);
                if count.get() == 2 {
                    notify.notify_waiters();
                } else {
                    notify.notified().await;
                }
                Ok(arguments)
            })
        }
    }
    let events = run_capture(tokio::task::LocalSet::new().run_until(async {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            let tools = Tools::default();
            let executions = Rc::new(Cell::new(0));
            let _registration = tools
                .register(
                    ToolSpec {
                        default_policy: None,
                        name: "test.timing".into(),
                        description: "rendezvous".into(),
                        input: json!({"type":"object"}),
                        output: json!({"type":"object"}),
                        permission: Permission::Manage,
                        parallel: true,
                        generation: 0,
                    },
                    Rendezvous(
                        executions.clone(),
                        Rc::new(tokio::sync::Notify::new()),
                    ),
                )
                .unwrap();
            let calls = (0..2)
                .map(|index| ToolCall {
                    id: format!("private-call-{index}"),
                    name: "test.timing".into(),
                    arguments: json!({"index":index,"body":"private-body"}),
                })
                .collect::<Vec<_>>();
            let mut batch = calls
                .iter()
                .cloned()
                .map(ModelEvent::Call)
                .collect::<Vec<_>>();
            batch.push(ModelEvent::Finished);
            let model = ScriptedModel(RefCell::new(VecDeque::from([
                Ok(batch),
                Ok(vec![ModelEvent::Text("done".into()), ModelEvent::Finished]),
            ])));
            let mut config = AgentSettings::demo();
            config.context_limit = 1_000_000;
            config.roles[1].manage = manage;
            config.roles[1].tools.push("test.timing".into());
            let client = start(
                config,
                BTreeMap::from([(
                    "test".into(),
                    Rc::new(model) as Rc<dyn Model>,
                )]),
                tools,
                Journal::memory(),
                Snapshot::default(),
            )
            .unwrap()
            .client;
            let directory = tempfile::tempdir().unwrap();
            let agent = client
                .command(Command::CreateAgent {
                    name: "timing".into(),
                    role: "reviewer".into(),
                    model: "test".into(),
                    workspace: directory.path().into(),
                })
                .await
                .unwrap();
            client
                .command(Command::SetYolo {
                    scope: ApprovalScope::Workspace,
                    enabled: true,
                })
                .await
                .unwrap();
            let turn = client
                .command(Command::SendMessage {
                    agent,
                    text: "run".into(),
                    blocks: vec![],
                })
                .await
                .unwrap();
            let mut notifications = client.subscribe();
            loop {
                let snapshot = client.snapshot().await.unwrap();
                let execution = &snapshot.turns[&turn].execution;
                if execution.state == TaskState::Completed {
                    let messages = &snapshot.sessions
                        [&snapshot.turns[&turn].session]
                        .messages;
                    let results = messages
                        .iter()
                        .filter(|message| message.role == "tool")
                        .collect::<Vec<_>>();
                    assert_eq!(results.len(), 2);
                    for (call, result) in calls.iter().zip(results) {
                        assert_eq!(result.call_id.as_ref(), Some(&call.id));
                        let content: serde_json::Value =
                            serde_json::from_str(&result.content).unwrap();
                        if manage {
                            assert_eq!(content["ok"], true);
                            assert_eq!(content["result"], call.arguments);
                        } else {
                            assert_eq!(content["ok"], false);
                            let error: Error = serde_json::from_value(
                                content["error"].clone(),
                            )
                            .unwrap();
                            assert_eq!(error.kind(), "PermissionDenied");
                            assert!(matches!(
                                error,
                                Error::PermissionDenied(_)
                                    | Error::PermissionRejected(_)
                            ));
                            assert!(content.get("result").is_none());
                        }
                    }
                    assert_eq!(executions.get(), if manage { 2 } else { 0 });
                    break;
                }
                assert!(
                    !execution.state.terminal(),
                    "unexpected terminal: {execution:?}"
                );
                notifications.recv().await.unwrap();
            }
            client.shutdown().await.unwrap();
        })
        .await
        .expect("parallel rendezvous timed out");
    }));
    for event in &events {
        assert!(!event.contains("private-call-"));
        assert!(!event.contains("private-body"));
    }
    let timings = events
        .iter()
        .filter(|event| event.contains("event=\"tool_timing\""))
        .collect::<Vec<_>>();
    if std::env::var_os("MAGUMU_PERF").as_deref()
        != Some(std::ffi::OsStr::new("1"))
    {
        assert!(timings.is_empty());
        return;
    }
    assert_eq!(timings.len(), 16);
    for hash in timings
        .iter()
        .filter(|event| event.contains("phase=\"call\""))
    {
        let hash = hash
            .split("call_hash=")
            .nth(1)
            .unwrap()
            .split(';')
            .next()
            .unwrap();
        let related = timings
            .iter()
            .filter(|event| event.contains(hash))
            .collect::<Vec<_>>();
        assert_eq!(related.len(), 8);
        for phase in [
            "budget_admission",
            "authorization_prepare",
            "prepare_admission",
            "execute",
            "tool_done_send",
            "result_encoding",
            "messages_send",
            "call",
        ] {
            assert!(
                related
                    .iter()
                    .any(|event| event.contains(&format!("phase=\"{phase}\"")))
            );
        }
        for phase in ["authorization_prepare", "prepare_admission", "call"] {
            let event = related
                .iter()
                .find(|event| event.contains(&format!("phase=\"{phase}\"")))
                .unwrap();
            let status = if manage { "success" } else { "failed" };
            assert!(event.contains(&format!("outcome=\"{status}\"")));
        }
        let budget = related
            .iter()
            .find(|event| event.contains("phase=\"budget_admission\""))
            .unwrap();
        assert!(budget.contains("outcome=\"success\""));
        assert!(events.iter().any(|event| event.contains(if manage {
            "tool_completed"
        } else {
            "tool_failed"
        }) && event.contains(hash)));
    }
}

#[test]
fn budget_failure_preserves_error_and_nested_terminal_hash() {
    let events = run_capture(async {
        let mut timing = Timing::with_enabled(true, 1, 2, "budget-call", None);
        let result = timing
            .measure("prepare_admission", async {
                timing
                    .measure::<()>("budget_admission", async {
                        Err(Error::Cancelled)
                    })
                    .await?;
                timing
                    .measure("authorization_prepare", async { Ok(()) })
                    .await
            })
            .await;
        assert!(matches!(result, Err(Error::Cancelled)));
        timing.finish(outcome(&result));
    });
    let hash = call_hash(1, 2, "budget-call");
    assert_eq!(events.len(), 3);
    for phase in ["budget_admission", "prepare_admission", "call"] {
        let event = events
            .iter()
            .find(|event| event.contains(&format!("phase=\"{phase}\"")))
            .unwrap();
        assert!(event.contains(&hash));
        assert!(event.contains("outcome=\"cancelled\""));
    }
}

#[test]
fn disabled_has_no_events_and_preserves_result() {
    let events = run_capture(async {
        let timing = Timing::with_enabled(false, 1, 2, "secret", None);
        assert_eq!(
            timing.measure("execute", async { Ok(42) }).await.unwrap(),
            42
        );
        assert_eq!(timing.measure_sync("encoding", || Ok(17)).unwrap(), 17);
    });
    assert!(events.is_empty());
}

#[test]
fn stages_include_failure_cancellation_and_dropped_futures() {
    let events = run_capture(async {
        let mut timing = Timing::with_enabled(true, 1, 2, "private-call", None);
        timing
            .measure("prepare", async {
                let before = Span::current().id().unwrap();
                tokio::task::yield_now().await;
                assert_eq!(Span::current().id(), Some(before));
                tracing::debug!(event = "phase_child");
                Ok(())
            })
            .await
            .unwrap();
        assert!(
            timing
                .measure::<()>("execute", async {
                    Err(Error::InvalidArguments("private-error".into()))
                })
                .await
                .is_err()
        );
        assert!(matches!(
            timing
                .measure::<()>("cancel", async { Err(Error::Cancelled) })
                .await,
            Err(Error::Cancelled)
        ));
        {
            let mut pending = Box::pin(
                timing.measure::<()>("pending", std::future::pending()),
            );
            assert!(futures_util::poll!(&mut pending).is_pending());
        }
        timing.finish("cancelled");
    });
    assert_eq!(events.len(), 6);
    let hash = call_hash(1, 2, "private-call");
    for event in &events {
        assert!(event.contains(&hash));
        assert!(event.contains("agent=1;run=2;"));
        assert!(event.contains("span:"));
        if !event.contains("phase_child") {
            assert!(event.contains("offset_us="));
            assert!(event.contains("elapsed_us="));
        }
        assert!(!event.contains("private-call"));
        assert!(!event.contains("private-error"));
    }
    for outcome in ["success", "failed", "cancelled", "dropped"] {
        assert!(events.iter().any(|event| event.contains(outcome)));
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(16))]
    #[test]
    fn generated_identifiers_and_outputs_stay_private(
        call in ".{1,128}", value in any::<i64>(), agent in any::<u64>(),
        run in any::<u64>(),
    ) {
        let secret = format!("private-sentinel:{call}");
        let hash = call_hash(agent, run, &secret);
        prop_assert_eq!(hash.len(), 71);
        prop_assert_eq!(&hash, &call_hash(agent, run, &secret));
        prop_assert_ne!(&hash, &call_hash(agent ^ 1, run, &secret));
        prop_assert_ne!(&hash, &call_hash(agent, run ^ 1, &secret));
        let events = run_capture(async {
            let mut timing = Timing::with_enabled(true, agent, run, &secret, None);
            let output = timing.measure("execute", async { Ok(value) }).await;
            assert_eq!(output.unwrap(), value);
            timing.finish("success");
        });
        prop_assert_eq!(events.len(), 2);
        for event in events {
            prop_assert!(event.contains(&hash));
            prop_assert!(!event.contains(&secret));
        }
    }
}
