//! 本地HTTP、类型化回调和真实线程归属的联合验收。
use super::*;
use composition_compat::ExportObject;
use std::{
    cell::RefCell,
    sync::{Arc, Mutex},
    thread::ThreadId,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tracing::field::{Field, Visit};
use tracing_subscriber::{Layer, layer::SubscriberExt};

#[derive(Clone, Default)]
struct Threads(
    Arc<Mutex<Vec<(String, String, ThreadId)>>>,
    Arc<Mutex<std::collections::HashSet<ThreadId>>>,
);
impl Threads {
    fn select(&self, application: &Application) {
        let mut threads = self.1.lock().unwrap();
        threads.clear();
        threads.insert(std::thread::current().id());
        threads.extend(
            application
                .workers()
                .unwrap()
                .iter()
                .map(|domain| domain.thread_id()),
        );
    }
}
#[derive(Default)]
struct Fields {
    event: String,
    phase: String,
}
impl Visit for Fields {
    fn record_str(&mut self, field: &Field, value: &str) {
        match field.name() {
            "event" => self.event = value.into(),
            "phase" => self.phase = value.into(),
            _ => {}
        }
    }
    fn record_debug(&mut self, _: &Field, _: &dyn std::fmt::Debug) {}
}
impl<S: tracing::Subscriber> Layer<S> for Threads {
    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        _: tracing_subscriber::layer::Context<'_, S>,
    ) {
        if !self
            .1
            .lock()
            .unwrap()
            .contains(&std::thread::current().id())
        {
            return;
        }
        let mut fields = Fields::default();
        event.record(&mut fields);
        if fields.event == "model_execution_domain"
            || fields.event == "model_audit_domain"
        {
            self.0.lock().unwrap().push((
                fields.event,
                fields.phase,
                std::thread::current().id(),
            ));
        }
    }
}
struct Observer {
    main: ThreadId,
    events: Rc<RefCell<Vec<ModelEvent>>>,
    cancel: tokio_util::sync::CancellationToken,
}
#[composition_compat::component_interface(
    namespace = "agent",
    name = "model_observer",
    version = 4
)]
impl Observer {
    pub fn admit_retry(&self) -> composition_compat::Result<Result<()>> {
        assert_eq!(self.main, std::thread::current().id());
        Ok(Ok(()))
    }
    pub async fn cancelled(&self) -> composition_compat::Result<()> {
        assert_eq!(self.main, std::thread::current().id());
        self.cancel.cancelled().await;
        Ok(())
    }
    pub fn push(
        &self,
        event: ModelEvent,
    ) -> composition_compat::Result<Result<()>> {
        assert_eq!(self.main, std::thread::current().id());
        self.events.borrow_mut().push(event);
        Ok(Ok(()))
    }
}
async fn receive(socket: &mut tokio::net::TcpStream) {
    let mut bytes = Vec::new();
    loop {
        if let Some(end) =
            bytes.windows(4).position(|value| value == b"\r\n\r\n")
        {
            let header = std::str::from_utf8(&bytes[..end]).unwrap();
            let length: usize = header
                .lines()
                .filter_map(|line| line.split_once(':'))
                .find(|(key, _)| key.eq_ignore_ascii_case("content-length"))
                .unwrap()
                .1
                .trim()
                .parse()
                .unwrap();
            if bytes.len() >= end + 4 + length {
                return;
            }
        }
        let mut chunk = [0; 4096];
        let count = socket.read(&mut chunk).await.unwrap();
        assert!(count > 0);
        bytes.extend_from_slice(&chunk[..count]);
    }
}
async fn server(listener: tokio::net::TcpListener, responses: bool) {
    let mut pending = Vec::new();
    // 两个worker都发出真实HTTP后才回复，证明请求同时在途。
    for _ in 0..2 {
        let (mut socket, _) = listener.accept().await.unwrap();
        receive(&mut socket).await;
        pending.push(socket);
    }
    let body = if responses {
        concat!(
            "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"content_index\":0,\"delta\":\"worker reply\"}\n\n",
            "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"usage\":{\"input_tokens\":123,\"output_tokens\":7},\"output\":[{\"type\":\"message\",\"id\":\"msg_1\",\"role\":\"assistant\",\"status\":\"completed\",\"content\":[{\"type\":\"output_text\",\"text\":\"worker reply\"}]}]}}\n\n",
        )
    } else {
        concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"worker reply\"},\"finish_reason\":null}]}\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":123,\"completion_tokens\":7}}\n\n",
            "data: [DONE]\n\n",
        )
    };
    for (index, mut socket) in pending.into_iter().enumerate() {
        let body = body.replace("123", if index == 0 { "123" } else { "246" });
        socket.write_all(format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len(),
        ).as_bytes()).await.unwrap();
    }
}
fn request(provider: &str, endpoint: &str, responses: bool) -> OpenRequest {
    serde_json::from_value(serde_json::json!({
        "provider": {
            "name": provider,
            "adapter": if responses { RESPONSES } else { OPENAI },
            "endpoint": endpoint,
            "models": [{"name": "remote", "model": "remote", "context_length": 8192}],
        },
        "model": {"name": "remote", "model": "remote", "context_length": 8192},
    })).unwrap()
}
async fn generate(
    backend: &crate::model_bridge::service::Backend,
    app: &Application,
    scope: &composition_host::Scope,
) {
    let cancel = tokio_util::sync::CancellationToken::new();
    let events = Rc::new(RefCell::new(Vec::new()));
    let object = Rc::new(Observer {
        main: std::thread::current().id(),
        events: events.clone(),
        cancel: cancel.clone(),
    })
    .export(&app.executor(), scope.context())
    .unwrap();
    let input = ModelRequest {
        audit: None,
        thinking: None,
        cache_key: None,
        messages: vec![Message::text("user", "worker probe")],
        tools: vec![],
        output_limit: Some(32),
    };
    let effect = backend
        .generate(scope.context(), input, ObjectRef::new(object).unwrap())
        .await
        .unwrap();
    effect.value.unwrap().unwrap();
    cancel.cancel();
    assert!(events.borrow().iter().any(|event| matches!(event, ModelEvent::Text(text) if text == "worker reply")));
    assert!(
        events
            .borrow()
            .iter()
            .any(|event| matches!(event, ModelEvent::UsageDetails(usage)
        if [123, 246].contains(&usage.input) && usage.output == 7))
    );
}
#[tokio::test]
async fn worker_http_count_audit_callbacks_and_owner_lifetime() {
    let observed = Threads::default();
    tracing::subscriber::set_global_default(
        tracing_subscriber::registry().with(observed.clone()),
    )
    .unwrap();
    tokio::task::LocalSet::new()
        .run_until(async {
            for responses in [false, true] {
                observed.0.lock().unwrap().clear();
                tokio::time::timeout(
                    std::time::Duration::from_secs(30),
                    scenario(observed.clone(), responses),
                )
                .await
                .unwrap();
                for limit in [1, 2] {
                    observed.0.lock().unwrap().clear();
                    tokio::time::timeout(
                        std::time::Duration::from_secs(30),
                        provider_tests::scenario(
                            observed.clone(),
                            responses,
                            limit,
                        ),
                    )
                    .await
                    .unwrap();
                }
            }
            observed.0.lock().unwrap().clear();
            tokio::time::timeout(
                std::time::Duration::from_secs(30),
                eviction_tests::scenario(observed),
            )
            .await
            .unwrap();
        })
        .await;
}

#[path = "worker_eviction_tests.rs"]
mod eviction_tests;
#[path = "worker_provider_tests.rs"]
mod provider_tests;
async fn scenario(observed: Threads, responses: bool) {
    let main = std::thread::current().id();
    let root = tempfile::tempdir().unwrap();
    let app = Application::new();
    app.start().await.unwrap();
    app.configure_execution(composition_host::ExecutionSettings {
        workers: 2,
        ..Default::default()
    })
    .await
    .unwrap();
    observed.select(&app);
    magumu_model::network_audit::install(
        &app,
        magumu_model::network_audit::Settings {
            mode: magumu_model::network_audit::Mode::Required,
            ..Default::default()
        },
        Some(root.path().join("audit")),
    )
    .await
    .unwrap();
    let owner = app
        .scope(
            "worker.adapter",
            vec![magumu_model::network_audit::INTERFACE.into()],
        )
        .await
        .unwrap();
    let caller = app
        .scope(
            "worker.caller",
            vec![magumu_model::network_audit::INTERFACE.into()],
        )
        .await
        .unwrap();
    let adapter = AdapterFactory {
        application: app.clone(),
        attachments: AttachmentStore::new(root.path().join("attachments")),
        responses,
        pools: Rc::new(RefCell::new(FactoryCache::default())),
        executor: app.executor(),
        owner: owner.context(),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::task::spawn_local(server(listener, responses));
    let first = request("p0", &endpoint, responses);
    let second = first.clone();
    let provider: magumu_model::ProviderSettings =
        first.provider.clone().into();
    let first_domain = crate::model_bridge::factory::placement(
        &app,
        &caller.context(),
        &provider,
    )
    .unwrap()
    .unwrap()
    .id();
    let other = loop {
        let scope = app
            .scope(
                "worker.other",
                vec![magumu_model::network_audit::INTERFACE.into()],
            )
            .await
            .unwrap();
        let domain = crate::model_bridge::factory::placement(
            &app,
            &scope.context(),
            &provider,
        )
        .unwrap()
        .unwrap()
        .id();
        if domain != first_domain {
            break scope;
        }
        scope.close().await.unwrap();
    };
    let (a, b, same) = tokio::join!(
        adapter.open_model(caller.context(), first.clone()),
        adapter.open_model(other.context(), second.clone()),
        adapter.open_model(caller.context(), first.clone()),
    );
    let (a, b, same) = (
        a.unwrap().unwrap(),
        b.unwrap().unwrap(),
        same.unwrap().unwrap(),
    );
    assert_eq!(adapter.pools.borrow().len(), 1);
    let (first_count, duplicate_count) = tokio::join!(
        a.tokens(caller.context(), TokenInput::Text("count probe".into())),
        same.tokens(caller.context(), TokenInput::Text("count probe".into())),
    );
    assert!(first_count.unwrap() > 0);
    assert!(duplicate_count.unwrap() > 0);
    assert!(
        b.tokens(other.context(), TokenInput::Text("count probe".into()))
            .await
            .unwrap()
            > 0
    );
    let ((), ()) =
        tokio::join!(generate(&a, &app, &caller), generate(&b, &app, &other));
    server.await.unwrap();
    let counted = TokenInput::Request {
        messages: vec![Message::text("user", "worker probe")],
        tools: vec![],
    };
    let left = a.tokens(caller.context(), counted.clone()).await.unwrap();
    let right = b.tokens(other.context(), counted).await.unwrap();
    assert_eq!(left, right, "同模型共享校准须跨域一致");
    assert!([123, 246].contains(&left), "完整输入须保留真实usage锚点");
    verify_paged_count(&a, &app, &caller, left).await;
    caller.close().await.unwrap();
    other.close().await.unwrap();
    let next = app
        .scope(
            "worker.next",
            vec![magumu_model::network_audit::INTERFACE.into()],
        )
        .await
        .unwrap();
    let reused = adapter
        .open_model(next.context(), first)
        .await
        .unwrap()
        .unwrap();
    assert!(
        reused
            .tokens(next.context(), TokenInput::Text("still alive".into()))
            .await
            .unwrap()
            > 0
    );
    let page = magumu_model::network_audit::Client::new(app.clone())
        .page(0, 10)
        .await
        .unwrap();
    assert_eq!(page.records.len(), 2);
    drop((a, b, same, reused, adapter));
    next.close().await.unwrap();
    owner.close().await.unwrap();
    app.shutdown().await.unwrap();
    let observations = observed.0.lock().unwrap();
    for phase in ["create", "count", "generate", "drop"] {
        let threads: std::collections::HashSet<_> = observations
            .iter()
            .filter(|(event, value, _)| {
                event == "model_execution_domain" && value == phase
            })
            .map(|(_, _, thread)| *thread)
            .collect();
        assert_eq!(threads.len(), 2, "{phase}: {observations:?}");
        assert!(!threads.contains(&main), "{phase} ran on main");
    }
    assert_eq!(
        observations
            .iter()
            .filter(|(event, phase, _)| event == "model_execution_domain"
                && phase == "create")
            .count(),
        2
    );
    for phase in ["begin", "finish"] {
        let callbacks: Vec<_> = observations
            .iter()
            .filter(|(event, value, _)| {
                event == "model_audit_domain" && value == phase
            })
            .collect();
        assert_eq!(callbacks.len(), 2);
        assert!(callbacks.iter().all(|(_, _, thread)| *thread == main));
    }
    assert_eq!(app.executor().live_endpoints(), 0);
}

async fn verify_paged_count(
    backend: &crate::model_bridge::service::Backend,
    app: &Application,
    scope: &composition_host::Scope,
    expected: u64,
) {
    use crate::model_bridge::paged_count::{self, PagedCountOutcome};
    use composition_compat::portable::CallContext;
    use std::cell::Cell;
    use tokio::sync::Notify;
    use tokio_util::sync::CancellationToken;

    let context =
        CallContext::local(scope.context(), scope.context(), app.executor());
    let header = magumu_agent::model::Request {
        id: "worker-count".into(),
        messages: vec![],
        tools: vec![],
        thinking: magumu_agent::model::Thinking::Adaptive,
        output_limit: None,
        cache_key: None,
    };
    let pulls = Rc::new(Cell::new(0));
    let reads = pulls.clone();
    let caller_thread = std::thread::current().id();
    let source = paged_count::publish_source(
        &context,
        CancellationToken::new(),
        move |_| {
            assert_eq!(std::thread::current().id(), caller_thread);
            let pull = reads.get();
            reads.set(pull + 1);
            Box::pin(async move {
                Ok((pull == 0)
                    .then(|| vec![Message::text("user", "worker probe")]))
            })
        },
    )
    .unwrap();
    assert_eq!(
        paged_count::count(
            scope.context(),
            None,
            backend.alias.clone(),
            header.clone(),
            source.clone(),
        )
        .await
        .unwrap(),
        PagedCountOutcome::Unsupported,
    );
    assert_eq!(pulls.get(), 0);
    assert_eq!(
        backend
            .count_paged(scope.context(), header.clone(), source)
            .await
            .unwrap(),
        PagedCountOutcome::Counted(expected),
    );
    assert_eq!(pulls.get(), 2);

    let started = Rc::new(Notify::new());
    let signal = started.clone();
    let drained = Rc::new(Cell::new(false));
    let finished = drained.clone();
    let cancel = CancellationToken::new();
    let source =
        paged_count::publish_source(&context, cancel.clone(), move |cancel| {
            let finished = finished.clone();
            signal.notify_one();
            Box::pin(async move {
                cancel.cancelled().await;
                tokio::task::yield_now().await;
                finished.set(true);
                Ok(None)
            })
        })
        .unwrap();
    let (result, ()) = tokio::join!(
        backend.count_paged(scope.context(), header, source),
        async {
            started.notified().await;
            cancel.cancel();
        },
    );
    assert!(matches!(result, Err(Error::Cancelled)));
    assert!(drained.get());
}
