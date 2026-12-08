//! 受限目录共享明确授予的原槽；重新声明契约不能获得环境中的其他服务权限
use composition_compat::*;
use composition_core::{FiberState, Runtime, View};
use std::{cell::Cell, collections::BTreeMap, rc::Rc};
fn contract(name: &str) -> Contract {
    Contract {
        interface: InterfaceId {
            namespace: "test".into(),
            name: name.into(),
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
    }
}
#[tokio::test]
async fn restricted_catalogue_reuses_granted_slots_without_ambient_resolution_and_redeclaration_cannot_gain_access()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let executor = LocalExecutor::new();
            let runtime = Runtime::new_local();
            let interfaces = Interfaces::default();
            interfaces.declare_contract(contract("allowed")).unwrap();
            interfaces.declare_contract(contract("private")).unwrap();
            let loader = Loader::new(executor.clone(), interfaces.clone());
            let local = executor.clone();
            let provider = loader
                .native(
                    Definition {
                        name: "provider".into(),
                        backend: "native".into(),
                        source: String::new(),
                        inject: vec![],
                        provide: vec![
                            "test.allowed/v1".into(),
                            "test.private/v1".into(),
                        ],
                    },
                    move |owner, _| {
                        let local = local.clone();
                        Box::pin(async move {
                            for name in ["allowed", "private"] {
                                let descriptor = contract(name);
                                let object = Object::export(
                                    &local,
                                    owner.clone(),
                                    descriptor,
                                    move |_, _, _| {
                                        Box::pin(async move {
                                            Ok(Effect::read(Value::String(
                                                name.into(),
                                            )))
                                        })
                                    },
                                )?;
                                owner.provide_object(&local, object).await?;
                            }
                            Ok(Effect::read(Value::Null))
                        })
                    },
                )
                .unwrap();
            runtime.insert(provider, View::default()).await.unwrap();
            runtime.settle().await.unwrap();
            let restricted =
                interfaces.restricted(&["test.allowed/v1".into()]).unwrap();
            assert_eq!(
                restricted.service_key("test.allowed/v1").unwrap(),
                interfaces.service_key("test.allowed/v1").unwrap()
            );
            assert!(matches!(
                restricted.service_key("test.private/v1"),
                Err(Error::UnknownInterface(_))
            ));
            let success = Rc::new(Cell::new(false));
            let output = success.clone();
            let consumer = Loader::new(executor.clone(), restricted.clone())
                .native(
                    Definition {
                        name: "restricted-consumer".into(),
                        backend: "native".into(),
                        source: String::new(),
                        inject: vec!["test.allowed/v1".into()],
                        provide: vec![],
                    },
                    move |owner, _| {
                        let output = output.clone();
                        Box::pin(async move {
                            let allowed =
                                owner.require_object("test.allowed/v1").await?;
                            assert_eq!(
                                allowed
                                    .invoke(&owner, "read", vec![])
                                    .await?
                                    .string()?,
                                "allowed"
                            );
                            assert!(matches!(
                                owner.require_object("test.private/v1").await,
                                Err(Error::UnknownInterface(_))
                            ));
                            output.set(true);
                            Ok(Effect::read(Value::Null))
                        })
                    },
                )
                .unwrap();
            let consumer =
                runtime.insert(consumer, View::default()).await.unwrap();
            assert_eq!(
                runtime.settle().await.unwrap().get(consumer).unwrap().state,
                FiberState::Active
            );
            assert!(success.get());
            restricted.declare("test.private/v1").unwrap();
            assert_ne!(
                restricted.service_key("test.private/v1").unwrap(),
                interfaces.service_key("test.private/v1").unwrap()
            );
            runtime.shutdown().await.unwrap();
            executor.close().await.unwrap();
        })
        .await;
}
