//! 按需记录真实读取阶段；关闭时保留原future及资源释放顺序。
use crate::{Error, Result, capabilities::Invocation};
use sha2::{Digest, Sha256};
use std::{ffi::OsStr, future::Future, time::Instant};

/// 中立执行身份和脱敏调用身份，随单次读取创建。
pub(super) struct Identity {
    execution: String,
    invocation: String,
}

fn enabled(perf: Option<&OsStr>, debug: bool) -> bool {
    debug && perf == Some(OsStr::new("1"))
}

impl Identity {
    /// 仅在显式性能开关和DEBUG事件同时启用时构造。
    pub(super) fn new(invocation: &Invocation) -> Option<Self> {
        if !tracing::enabled!(target: "magumu_perf", tracing::Level::DEBUG) {
            return None;
        }
        if !enabled(std::env::var_os("MAGUMU_PERF").as_deref(), true) {
            return None;
        }
        Some(Self::from_invocation(invocation))
    }

    fn from_invocation(invocation: &Invocation) -> Self {
        Self {
            execution: invocation.execution.0.clone(),
            invocation: format!(
                "{:x}",
                Sha256::digest(invocation.invocation.0.as_bytes())
            ),
        }
    }
}

struct Timing<'a> {
    identity: &'a Identity,
    phase: &'static str,
    started: Instant,
    outcome: &'static str,
}

impl Drop for Timing<'_> {
    fn drop(&mut self) {
        tracing::debug!(
            target: "magumu_perf",
            parent: None,
            execution = %self.identity.execution,
            invocation = %self.identity.invocation,
            phase = self.phase,
            elapsed_us = self.started.elapsed().as_micros() as u64,
            outcome = self.outcome,
        );
    }
}

/// 保持结果及取消语义，记录阶段完成或future被释放。
pub(super) async fn measure<T>(
    identity: Option<&Identity>,
    phase: &'static str,
    future: impl Future<Output = Result<T>>,
) -> Result<T> {
    let Some(identity) = identity else {
        return future.await;
    };
    let mut timing = Timing {
        identity,
        phase,
        started: Instant::now(),
        outcome: "dropped",
    };
    let result = future.await;
    timing.outcome = match &result {
        Ok(_) => "ok",
        Err(Error::Cancelled) => "cancelled",
        Err(_) => "error",
    };
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        collections::BTreeMap,
        sync::{Arc, Mutex},
    };
    use tracing::{
        Event, Metadata, Subscriber,
        field::{Field, Visit},
        span,
    };

    type Events = Arc<Mutex<Vec<BTreeMap<String, String>>>>;

    struct Capture(Events);
    #[derive(Default)]
    struct Fields(BTreeMap<String, String>);

    impl Visit for Fields {
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            self.0.insert(field.name().into(), format!("{value:?}"));
        }
    }

    impl Subscriber for Capture {
        fn enabled(&self, _: &Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _: &span::Attributes<'_>) -> span::Id {
            span::Id::from_u64(1)
        }
        fn record(&self, _: &span::Id, _: &span::Record<'_>) {}
        fn record_follows_from(&self, _: &span::Id, _: &span::Id) {}
        fn enter(&self, _: &span::Id) {}
        fn exit(&self, _: &span::Id) {}
        fn event(&self, event: &Event<'_>) {
            assert_eq!(event.metadata().target(), "magumu_perf");
            assert_eq!(*event.metadata().level(), tracing::Level::DEBUG);
            assert!(event.is_root());
            let mut fields = Fields::default();
            event.record(&mut fields);
            self.0.lock().unwrap().push(fields.0);
        }
    }

    fn invocation(secret: &str) -> Invocation {
        Invocation {
            execution: magumu_agent::ExecutionId("execution-1".into()),
            invocation: magumu_agent::InvocationId(secret.into()),
            name: secret.into(),
            generation: 1,
            arguments: composition_compat::Data::from_json(serde_json::json!({
                "path": secret, "body": secret,
            }))
            .unwrap(),
        }
    }

    #[test]
    fn gate_requires_exact_opt_in_and_debug() {
        tracing::subscriber::with_default(
            tracing::subscriber::NoSubscriber::default(),
            || {
                assert!(
                    Identity::new(&invocation("private-invocation")).is_none()
                );
            },
        );
        for perf in [
            None,
            Some(OsStr::new("")),
            Some(OsStr::new("0")),
            Some(OsStr::new("true")),
            Some(OsStr::new("1")),
        ] {
            for debug in [false, true] {
                assert_eq!(
                    enabled(perf, debug),
                    debug && perf == Some(OsStr::new("1"))
                );
            }
        }
    }

    #[test]
    fn dropping_pending_measurement_preserves_future_cleanup() {
        struct Cleanup(Arc<Mutex<bool>>);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                *self.0.lock().unwrap() = true;
            }
        }
        let events = Events::default();
        tracing::subscriber::with_default(Capture(events.clone()), || {
            let identity =
                Identity::from_invocation(&invocation("private-invocation"));
            let cleaned = Arc::new(Mutex::new(false));
            let cleanup = Cleanup(cleaned.clone());
            let mut future =
                Box::pin(measure(Some(&identity), "page_read", async move {
                    let _cleanup = cleanup;
                    std::future::pending::<Result<()>>().await
                }));
            let mut cx =
                std::task::Context::from_waker(std::task::Waker::noop());
            assert!(future.as_mut().poll(&mut cx).is_pending());
            drop(future);
            assert!(*cleaned.lock().unwrap());
        });
        assert_eq!(events.lock().unwrap()[0]["outcome"], "\"dropped\"");
    }

    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(32))]
        #[test]
        fn logs_preserve_results_and_exclude_generated_secrets(
            suffix in ".{1,128}",
        ) {
            let secret = format!("sensitive-path-body-error-{suffix}");
            let source = invocation(&secret);
            let identity = Identity::from_invocation(&source);
            let events = Events::default();
            tracing::subscriber::with_default(Capture(events.clone()), || {
                tokio::runtime::Builder::new_current_thread()
                    .build()
                    .unwrap()
                    .block_on(async {
                    let value = measure(None, "read", async { Ok(7) }).await;
                    assert_eq!(value.unwrap(), 7);
                    assert!(events.lock().unwrap().is_empty());
                    let error = measure(None, "read", async {
                        Err::<(), _>(Error::Io(secret.clone()))
                    }).await;
                    assert!(matches!(error,
                        Err(Error::Io(value)) if value == secret
                    ));
                    assert!(events.lock().unwrap().is_empty());
                    let value = measure(Some(&identity), "read", async {
                        Ok(secret.clone())
                    }).await;
                    assert_eq!(value.unwrap(), secret);
                    let error = measure(Some(&identity), "page_read", async {
                        Err::<(), _>(Error::Io(secret.clone()))
                    }).await;
                    assert!(matches!(error,
                        Err(Error::Io(value)) if value == secret
                    ));
                    let cancelled = measure(Some(&identity), "resolve", async {
                        Err::<(), _>(Error::Cancelled)
                    }).await;
                    assert!(matches!(cancelled, Err(Error::Cancelled)));
                });
            });
            let events = events.lock().unwrap();
            assert_eq!(events.len(), 3);
            let outcomes = ["ok", "error", "cancelled"];
            for (event, outcome) in events.iter().zip(outcomes) {
                let keys = event.keys().map(String::as_str).collect::<Vec<_>>();
                assert_eq!(keys, [
                    "elapsed_us", "execution", "invocation", "outcome", "phase",
                ]);
                assert_eq!(event["execution"], "execution-1");
                let hash = Sha256::digest(source.invocation.0.as_bytes());
                assert_eq!(event["invocation"], format!("{hash:x}"));
                assert_eq!(event["outcome"], format!("{outcome:?}"));
                assert!(event["elapsed_us"].parse::<u64>().is_ok());
                let logged = format!("{event:?}");
                assert!(!logged.contains("sensitive-path-body-error-"));
            }
        }
    }
}
