use super::*;
use std::cell::Cell;

#[derive(Clone, Copy)]
enum Rejection {
    Domain,
    Managed,
}

async fn rejected_observer_after_send(rejection: Rejection) {
    let app = crate::Application::new();
    app.start().await.unwrap();
    let scope = app.scope("model-bridge-after-send", vec![]).await.unwrap();
    let context =
        CallContext::local(scope.context(), scope.context(), app.executor());
    let failures = Rc::new(failure::Failures::default());
    let rejected = Error::Protocol("observer rejected delivery".into());
    let wire = failures.encode(rejected.clone(), None);
    let finishes = Rc::new(Cell::new(0));
    let deltas = Rc::new(Cell::new(0));
    let observer = k::Observer(Rc::new({
        let finishes = finishes.clone();
        let deltas = deltas.clone();
        move |_, event| {
            let wire = wire.clone();
            match event {
                Event::Finish(_) => finishes.set(finishes.get() + 1),
                Event::Delta(_) => deltas.set(deltas.get() + 1),
                _ => panic!("unexpected model event"),
            }
            Box::pin(async move {
                match rejection {
                    Rejection::Domain => Ok(Err(wire)),
                    Rejection::Managed => {
                        Err(composition_compat::Error::InvalidOperation(
                            "observer managed delivery failed".into(),
                        ))
                    }
                }
            })
        }
    }));
    let observer = k::ObserverClient::new(
        context.publish(Rc::new(observer)).unwrap(),
        context.clone(),
    )
    .unwrap();
    let delivery = observer
        .emit(Event::Delta("partial".into()))
        .await
        .map_err(convert::bridge)
        .and_then(|result| result.map_err(|error| failures.decode(&error)));
    let mut failure = Some(delivery.unwrap_err());
    retain_generation_failure(&mut failure, Error::NetworkAuditAfterSend);
    // Subscription and generation cleanup errors may arrive after the audit.
    retain_generation_failure(&mut failure, Error::Cancelled);
    retain_generation_failure(&mut failure, Error::Interrupted);
    let result = emit_finish_preserving_failure(
        &observer,
        convert::finish(&ModelFinish {
            reason: StopReason::Error,
            raw_reason: None,
        }),
        &failures,
        failure,
    )
    .await;
    assert_eq!(result, Err(Error::NetworkAuditAfterSend));
    assert_eq!(deltas.get(), 1);
    assert_eq!(finishes.get(), 1);
    scope.close().await.unwrap();
    app.shutdown().await.unwrap();
}

#[tokio::test]
async fn observer_domain_rejection_preserves_after_send_and_emits_finish() {
    tokio::task::LocalSet::new()
        .run_until(rejected_observer_after_send(Rejection::Domain))
        .await;
}

#[tokio::test]
async fn observer_managed_rejection_preserves_after_send_and_emits_finish() {
    tokio::task::LocalSet::new()
        .run_until(rejected_observer_after_send(Rejection::Managed))
        .await;
}

#[test]
fn ordinary_generation_failures_keep_the_first_error() {
    let mut failure = None;
    retain_generation_failure(&mut failure, Error::Cancelled);
    retain_generation_failure(&mut failure, Error::Interrupted);
    assert_eq!(failure, Some(Error::Cancelled));
}
