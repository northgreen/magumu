//! 运行时清单与Rust派生装配复用PreparedAssembly；未知契约由受管工厂发布
use composition_compat::{
    Definition, Effect, ExportObject, Result, Value, component_interface,
};
use composition_host::{Application, PreparedAssembly};
use std::rc::Rc;
struct LateService;
#[component_interface(namespace = "assembly", name = "late", version = 1)]
impl LateService {
    pub fn ping(&self) -> Result<String> {
        Ok("late service".into())
    }
}
#[tokio::test]
async fn native_preparation_preserves_unknown_contract_discovery_and_scope_ownership()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let app = Application::new();
            app.start().await.unwrap();
            let interfaces = app.interfaces();
            let name = LateService::interface_id().key();
            interfaces.declare(&name).unwrap();
            assert!(
                interfaces.describe(&name).is_err(),
                "契约在激活前确实未知"
            );
            let local = app.executor();
            let descriptor = LateService::contract();
            let global = interfaces.clone();
            let definition = Definition {
                name: "manifest:late".into(),
                backend: "native".into(),
                source: String::new(),
                inject: vec![],
                provide: vec![name.clone()],
            };
            let prepared = PreparedAssembly::native(
                definition,
                &interfaces,
                move |owner, _| {
                    let (executor, global, descriptor) =
                        (local.clone(), global.clone(), descriptor.clone());
                    Box::pin(async move {
                        global.declare_contract(descriptor)?;
                        let object = Rc::new(LateService)
                            .export(&executor, owner.clone())?;
                        owner.provide_object(&executor, object).await?;
                        Ok(Effect::read(Value::Null))
                    })
                },
            )
            .unwrap();
            let parent =
                app.scope_root("manifest-owner", vec![]).await.unwrap();
            let installed = app
                .install_prepared_in(&parent.context(), prepared)
                .await
                .unwrap();
            assert_eq!(installed.interfaces, vec![name.clone()]);
            let caller = app
                .scope_root("late-caller", vec![name.clone()])
                .await
                .unwrap();
            let client = LateServiceClient::new(
                caller.require(&name).await.unwrap(),
                caller.context(),
            )
            .unwrap();
            assert_eq!(client.ping().await.unwrap(), "late service");
            caller.close().await.unwrap();
            parent.close().await.unwrap();
            assert!(client.ping().await.is_err());
            app.shutdown().await.unwrap();
            assert_eq!(app.executor().live_endpoints(), 0);
        })
        .await;
}
#[test]
fn malformed_dynamic_dependencies_are_rejected_before_running_a_factory() {
    let interfaces = composition_compat::Interfaces::default();
    let definition = Definition {
        name: "bad".into(),
        backend: "native".into(),
        source: String::new(),
        inject: vec![composition_compat::Requirement {
            target: "missing.service/v1".into(),
            presence: composition_compat::Presence::Required,
        }],
        provide: vec![],
    };
    let result = PreparedAssembly::native(definition, &interfaces, |_, _| {
        Box::pin(async { panic!("不能执行坏依赖工厂") })
    });
    assert!(result.is_err());
}
