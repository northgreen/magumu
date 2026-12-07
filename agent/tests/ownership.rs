//! 使用真实 core owner 与撤销令牌验证内存事实的代次边界。
use composition_compat::portable::CallContext;
use composition_compat::portable::ServiceRef;
use composition_compat::{CapabilityGrant, Data, Interfaces, Value};
use composition_host::Application;
use magumu_agent::facts::{Fact, FactBody};
use magumu_agent::model::{Request, Thinking};
use magumu_agent::*;
use std::rc::Rc;

fn session(ctx: &CallContext) -> MemorySession {
    let model = Model(Rc::new(|_, _| Box::pin(async { Ok(Ok(())) })));
    MemorySession::new(
        ExecutionId("ownership".into()),
        PreparedTurn {
            request: Request {
                id: "ownership".into(),
                messages: vec![],
                tools: vec![],
                thinking: Thinking::Off,
                output_limit: None,
                cache_key: None,
            },
            model: ServiceRef::new(ctx.publish(Rc::new(model)).unwrap())
                .unwrap(),
            tools: vec![],
            serial: false,
        },
    )
}
fn fact() -> Fact {
    Fact {
        execution: ExecutionId("ownership".into()),
        turn: 0,
        body: FactBody::Drained(Outcome::Completed),
    }
}
#[tokio::test]
async fn reexport_checks_real_origin_and_retired_generation() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let owner = app.scope("facts.owner", vec![]).await.unwrap();
            let other = app.scope("facts.other", vec![]).await.unwrap();
            let ctx = CallContext::local(
                owner.context(),
                owner.context(),
                app.executor(),
            );
            let other_ctx = CallContext::local(
                other.context(),
                other.context(),
                app.executor(),
            );
            let memory = session(&ctx);
            let (_, facts) = memory.publish(&ctx, &owner).await.unwrap();
            let client =
                FactsClient::new(facts.object, other_ctx.clone()).unwrap();
            let sequence = client.record(fact()).await.unwrap().unwrap();
            let (_, reexport) = memory.publish(&ctx, &owner).await.unwrap();
            let reexport =
                FactsClient::new(reexport.object, other_ctx.clone()).unwrap();
            assert_eq!(
                reexport.record(fact()).await.unwrap().unwrap(),
                sequence
            );
            assert!(reexport.confirm(sequence.clone()).await.unwrap().is_ok());
            assert!(memory.publish(&other_ctx, &other).await.is_err());
            let foreign_app = Application::new();
            foreign_app.start().await.unwrap();
            let foreign_owner =
                foreign_app.scope("other.runtime", vec![]).await.unwrap();
            let foreign_ctx = CallContext::local(
                foreign_owner.context(),
                foreign_owner.context(),
                foreign_app.executor(),
            );
            assert!(
                memory.publish(&foreign_ctx, &foreign_owner).await.is_err()
            );
            foreign_owner.close().await.unwrap();
            foreign_app.shutdown().await.unwrap();
            let foreign = session(&other_ctx);
            let (_, foreign) =
                foreign.publish(&other_ctx, &other).await.unwrap();
            let foreign = FactsClient::new(foreign.object, other_ctx).unwrap();
            let error = foreign
                .confirm(sequence.clone())
                .await
                .unwrap()
                .unwrap_err();
            assert_eq!(error.kind, FailureKind::Ownership);
            assert_eq!(memory.snapshot().len(), 1);
            let retired = owner.clone();
            owner.close().await.unwrap();
            assert!(memory.publish(&ctx, &retired).await.is_err());
            let replacement = app.scope("facts.owner", vec![]).await.unwrap();
            let replacement_ctx = CallContext::local(
                replacement.context(),
                replacement.context(),
                app.executor(),
            );
            assert!(
                memory
                    .publish(&replacement_ctx, &replacement)
                    .await
                    .is_err()
            );
            replacement.close().await.unwrap();
            let error = CallFailure::managed(
                client.confirm(sequence).await.unwrap_err(),
            );
            assert!(matches!(
                error.code.as_str(),
                "stale_activation" | "closed"
            ));
            other.close().await.unwrap();
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
#[tokio::test]
async fn revoked_managed_facts_preserve_capability_error() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let owner = app.scope("facts.revoked", vec![]).await.unwrap();
            let ctx = CallContext::local(
                owner.context(),
                owner.context(),
                app.executor(),
            );
            let memory = session(&ctx);
            let (_, facts) = memory.publish(&ctx, &owner).await.unwrap();
            let Value::Object(object) = facts.object.into_value() else {
                panic!("本地测试需要真实受管对象");
            };
            let directory = Interfaces::default();
            directory.grant_capability("facts".into(), object).unwrap();
            let grant = CapabilityGrant::default();
            let guarded = directory.guarded(grant.clone()).unwrap();
            let object = guarded.capability("facts").unwrap();
            let client = FactsClient::new(object, ctx).unwrap();
            let sequence = client.record(fact()).await.unwrap().unwrap();
            grant.revoke();
            let error = CallFailure::managed(
                client.confirm(sequence).await.unwrap_err(),
            );
            assert_eq!(error.kind, FailureKind::CapabilityRevoked);
            assert_eq!(error.domain, "composition.compat");
            assert_eq!(error.code, "capability_revoked");
            assert_eq!(*error.payload, Data::Null);
            assert_eq!(memory.snapshot().len(), 1);
            owner.close().await.unwrap();
            app.shutdown().await.unwrap();
        })
        .await;
}
#[test]
fn revision_and_core_cancellation_keep_typed_payload() {
    let error =
        CallFailure::managed(composition_compat::Error::RevisionConflict {
            expected: 7,
            actual: 11,
        });
    assert_eq!(error.code, "revision_conflict");
    assert_eq!(error.kind, FailureKind::Conflict);
    let Data::Map(payload) = *error.payload else {
        panic!("修订冲突需要结构化数值");
    };
    assert_eq!(payload["expected"], Data::Unsigned(7));
    assert_eq!(payload["actual"], Data::Unsigned(11));
    let error = CallFailure::managed(composition_compat::Error::Core(
        composition_core::Error::StaleActivation,
    ));
    assert_eq!(error.kind, FailureKind::Cancelled);
    assert_eq!(error.code, "stale_activation");
    assert_eq!(error.domain, "composition.core");
    assert_eq!(
        CallFailure::managed(composition_compat::Error::Closed).kind,
        FailureKind::Closed
    );
}
