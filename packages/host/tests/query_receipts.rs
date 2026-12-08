//! 长寿命只读查询不积累空回执，最终关闭仍回收真实服务和作用域
use composition_compat::*;
use composition_host::Application;
use std::collections::BTreeMap;
#[tokio::test]
async fn long_lived_read_only_calls_do_not_accumulate_empty_receipts() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let application = Application::new();
            application.start().await.unwrap();
            let contract = Contract {
                interface: InterfaceId {
                    namespace: "test".into(),
                    name: "query".into(),
                    major: 1,
                },
                types: BTreeMap::new(),
                methods: BTreeMap::from([(
                    "read".into(),
                    Method {
                        arguments: vec![],
                        output: Shape::String,
                    },
                )]),
            };
            application
                .provide(contract.clone(), move |owner, executor| {
                    let contract = contract.clone();
                    Box::pin(async move {
                        Object::export(
                            &executor,
                            owner,
                            contract,
                            move |_, _, _| {
                                Box::pin(async {
                                    Ok(Effect::read(Value::String(
                                        "read".into(),
                                    )))
                                })
                            },
                        )
                    })
                })
                .await
                .unwrap();
            let scope = application
                .scope("long-lived-reader", vec!["test.query/v1".into()])
                .await
                .unwrap();
            let object = scope.require("test.query/v1").await.unwrap();
            for _ in 0..512 {
                assert_eq!(
                    scope
                        .call(&object, "read", vec![])
                        .await
                        .unwrap()
                        .string()
                        .unwrap(),
                    "read"
                );
            }
            assert_eq!(
                application
                    .status()
                    .await
                    .unwrap()
                    .get(scope.id())
                    .unwrap()
                    .pending_effects,
                0
            );
            scope.close().await.unwrap();
            application.shutdown().await.unwrap();
        })
        .await;
}
