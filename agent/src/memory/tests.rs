//! 应用继续存活时释放消息状态与提供者捕获，避免端点保活环。
use super::*;
use crate::model::{Request, Thinking};
use composition_host::Application;
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(12))]
    #[test]
    fn dropped_session_releases_messages_and_model_while_app_is_live(
        text in ".{0,1024}", drop_owner_first in any::<bool>(),
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all().build().unwrap();
        runtime.block_on(tokio::task::LocalSet::new().run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let executor = app.executor();
            let baseline = executor.live_endpoints();
            let owner = app.scope("memory.release", vec![]).await.unwrap();
            let ctx = CallContext::local(owner.context(), owner.context(),
                executor.clone());
            let token = Rc::new(());
            let weak_token = Rc::downgrade(&token);
            let model = Model(Rc::new(move |_, _| {
                let _ = &token;
                Box::pin(async { Ok(Ok(())) })
            }));
            let mut message = Message::assistant();
            message.text = text;
            let session = MemorySession::new(ExecutionId("release".into()),
                PreparedTurn {
                    request: Request {
                        id: "release".into(), messages: vec![message],
                        tools: vec![], thinking: Thinking::Off,
                        output_limit: None, cache_key: None,
                    },
                    model: ServiceRef::new(ctx.publish(Rc::new(model))
                        .unwrap()).unwrap(), tools: vec![], serial: false,
                });
            let weak_state = Rc::downgrade(&session.0);
            let capabilities = session.publish(&ctx, &owner).await.unwrap();
            drop(ctx);
            if drop_owner_first {
                owner.close().await.unwrap();
                drop(capabilities);
                drop(session);
            } else {
                drop(session);
                drop(capabilities);
                owner.close().await.unwrap();
            }
            // Endpoint::drop 排队释放，观察实际消费完成后再断言。
            tokio::time::timeout(std::time::Duration::from_secs(2), async {
                while executor.live_endpoints() != baseline {
                    tokio::task::yield_now().await;
                }
            }).await.unwrap();
            assert!(weak_state.upgrade().is_none(), "消息会话应已释放");
            assert!(weak_token.upgrade().is_none(), "模型能力应已释放");
            let still_live = app.scope("application.still.live", vec![])
                .await.unwrap();
            still_live.close().await.unwrap();
            app.shutdown().await.unwrap();
        }));
    }
}
