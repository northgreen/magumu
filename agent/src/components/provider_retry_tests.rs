//! 纯策略边界；网络/取消/作用域现象由 tests/providers.rs 的回环服务器验证。
use super::{retry_delay, retryable};
use crate::*;
use std::{cell::Cell, rc::Rc};

fn busy(delay: Option<u64>) -> Result<()> {
    Err(Error::ModelHttp {
        code: None,
        status: 429,
        message: "busy".into(),
        retry_after_ms: delay,
    })
}

#[test]
fn retry_classification_only_accepts_explicit_http_or_transport_errors() {
    let mut policy = RetryPolicy::default();
    assert!(retryable(&busy(None), &policy));
    let transport = Err(Error::ModelTransport {
        phase: ModelTimeoutPhase::ResponseBody,
    });
    assert!(!retryable(&transport, &policy));
    policy.transport_errors = true;
    assert!(retryable(&transport, &policy));
    for result in [
        Ok(()),
        Err(Error::Cancelled),
        Err(Error::ModelTimeout {
            phase: ModelTimeoutPhase::ResponseHeaders,
            timeout_ms: 42,
        }),
        Err(Error::ModelIncomplete {
            reason: "error".into(),
        }),
        Err(Error::Protocol("decode".into())),
        Err(Error::PartialEffects("cleanup".into())),
    ] {
        assert!(!retryable(&result, &policy), "{result:?}");
    }
    policy.statuses.clear();
    assert!(!retryable(&busy(None), &policy));
}

#[test]
fn retry_after_overrides_exponential_delay_and_is_capped_without_jitter() {
    let policy = RetryPolicy {
        initial_delay_ms: 100,
        max_delay_ms: 1000,
        ..RetryPolicy::default()
    };
    for attempt in 1..=10 {
        assert_eq!(retry_delay(&busy(Some(0)), &policy, attempt), 0);
        assert_eq!(retry_delay(&busy(Some(37)), &policy, attempt), 37);
        assert_eq!(retry_delay(&busy(Some(u64::MAX)), &policy, attempt), 1000);
    }
}

#[test]
fn exponential_backoff_stays_within_jitter_and_saturation_bounds() {
    let policy = RetryPolicy {
        initial_delay_ms: 100,
        max_delay_ms: 1000,
        ..RetryPolicy::default()
    };
    for (attempt, minimum, maximum) in [(1, 100, 125), (2, 200, 250), (3, 400, 500)] {
        assert!((minimum..=maximum).contains(&retry_delay(&busy(None), &policy, attempt)));
    }
    assert_eq!(retry_delay(&busy(None), &policy, u32::MAX), 1000);
    let overflow = RetryPolicy {
        initial_delay_ms: u64::MAX,
        max_delay_ms: u64::MAX,
        ..policy
    };
    assert_eq!(retry_delay(&busy(None), &overflow, u32::MAX), u64::MAX);
}

#[tokio::test]
async fn even_non_text_events_latch_before_a_rejected_forward() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let scope = app.scope("test.event-latch", vec![]).await.unwrap();
            let observer = composition_compat::Object::export(
                &app.executor(),
                scope.context(),
                crate::components::model::observer_contract(),
                |_, _, _| {
                    Box::pin(async {
                        Err(composition_compat::Error::InvalidOperation(
                            "rejected".into(),
                        ))
                    })
                },
            )
            .unwrap();
            let published = Rc::new(Cell::new(false));
            let proxy = super::AttemptObserver {
                observer,
                published: published.clone(),
                stop: tokio_util::sync::CancellationToken::new(),
            };
            for event in [
                ModelEvent::Usage {
                    input: 1,
                    output: 0,
                },
                ModelEvent::Finished,
            ] {
                published.set(false);
                assert!(proxy.push(scope.context(), event).await.is_err());
                assert!(published.get(), "发布动作已发生，不能因转发失败而重放");
            }
            drop(proxy);
            scope.close().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
