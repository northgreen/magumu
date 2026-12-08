//! 超限的 Data、调用参数及 Replay 均取消生成并等待真实排空。
#[allow(dead_code)]
mod support;
use composition_compat::Data;
use magumu_agent::content::{Call, ContentBlock};
use magumu_agent::facts::FactBody;
use magumu_agent::model::{ModelEvent, Replay};
use magumu_agent::*;
use std::cell::Cell;
use std::rc::Rc;
use support::*;

#[tokio::test]
async fn oversized_saved_payload_cancels_and_drains_before_fact() {
    tokio::task::LocalSet::new()
        .run_until(async {
            for kind in 0..3 {
                let drained = Rc::new(Cell::new(false));
                let done = drained.clone();
                let model =
                    Model(Rc::new(move |ctx, (_, observer, control)| {
                        let done = done.clone();
                        Box::pin(async move {
                            let cancellation = control.subscribe(&ctx).await?;
                            let observer =
                                ObserverClient::new(observer.object, ctx)?;
                            if let Err(error) = observer
                                .emit(ModelEvent::Delta(
                                    "accepted-prefix".into(),
                                ))
                                .await?
                            {
                                return Ok(Err(error));
                            }
                            let value = Data::Bytes(vec![0; 2_097_152]);
                            let event = match kind {
                                0 => ModelEvent::Content(ContentBlock::Data(
                                    value,
                                )),
                                1 => ModelEvent::Call(Call {
                                    id: InvocationId("oversized".into()),
                                    tool: "bounded".into(),
                                    arguments: value,
                                }),
                                _ => ModelEvent::Replay(Replay {
                                    domain: "bounded".into(),
                                    value,
                                }),
                            };
                            let error =
                                observer.emit(event).await?.unwrap_err();
                            assert_eq!(error.code, "body_limit");
                            assert!(cancellation.wait().await?);
                            cancellation.release().await?;
                            tokio::time::sleep(
                                std::time::Duration::from_millis(2),
                            )
                            .await;
                            done.set(true);
                            Ok(Err(error))
                        })
                    }));
                let harness = Harness::new(
                    ExecutionId(format!("payload-{kind}")),
                    |ctx| turn(ctx, model, vec![], false),
                    quiet_events(),
                )
                .await;
                let outcome = tokio::time::timeout(
                    std::time::Duration::from_secs(3),
                    harness.run(),
                )
                .await
                .unwrap();
                let Outcome::Failed(error) = outcome else {
                    panic!("超限必须保留协议错误");
                };
                assert_eq!(error.code, "body_limit");
                assert!(drained.get());
                let facts = harness.facts();
                let FactBody::ModelCompleted(model) = &facts[1].body else {
                    panic!("超限后仍须保留已排空的完成事实");
                };
                assert_eq!(model.message.text, "accepted-prefix");
                assert!(model.message.content.is_empty());
                assert!(model.message.calls.is_empty());
                assert!(model.message.replay.is_none());
                harness.close().await;
            }
        })
        .await;
}
