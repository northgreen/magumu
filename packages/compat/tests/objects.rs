//! 自描述对象严格值校验、错误结果保留undo及旧owner拒绝调用的运行时验收
use composition_compat::*;
use composition_core::{Runtime, View};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
};
fn contract() -> Contract {
    Contract {
        interface: InterfaceId {
            namespace: "test".into(),
            name: "counter".into(),
            major: 1,
        },
        types: BTreeMap::new(),
        methods: BTreeMap::from([(
            "add".into(),
            Method {
                arguments: vec![Shape::Integer {
                    signed: true,
                    bits: 8,
                }],
                output: Shape::Integer {
                    signed: true,
                    bits: 64,
                },
            },
        )]),
    }
}
#[test]
fn contract_checks_exact_fields_ranges_unknown_refs_and_fingerprints() {
    let c = contract();
    assert_eq!(c.fingerprint().unwrap().len(), 64);
    let mut next = c.clone();
    next.methods.get_mut("add").unwrap().output = Shape::String;
    assert_ne!(c.fingerprint().unwrap(), next.fingerprint().unwrap());
    assert!(matches!(
        c.check_arguments("missing", &[]),
        Err(Error::UnknownMethod(_))
    ));
    assert!(matches!(
        c.check_arguments("add", &[Value::Integer(128)]),
        Err(Error::InvalidValue { .. })
    ));
    next.types
        .insert("Missing".into(), Shape::Ref("Unknown".into()));
    assert!(next.validate().is_err());
    let mut c = c;
    c.types.insert(
        "Node".into(),
        Shape::Record(BTreeMap::from([("label".into(), Shape::String)])),
    );
    c.methods.get_mut("add").unwrap().arguments =
        vec![Shape::Ref("Node".into())];
    assert!(
        c.check_arguments(
            "add",
            &[Value::Record {
                type_name: "Node".into(),
                fields: composition_compat::ValueMap::from([(
                    "label".into(),
                    Value::String("ok".into())
                )])
            }]
        )
        .is_ok()
    );
    assert!(
        c.check_arguments(
            "add",
            &[Value::Map(composition_compat::ValueMap::from([
                ("label".into(), Value::String("ok".into())),
                ("extra".into(), Value::Null)
            ]))]
        )
        .is_err()
    );
}
#[tokio::test]
async fn object_validates_before_dispatch_keeps_undo_on_bad_output_and_rejects_stale_owner()
 {
    tokio::task::LocalSet::new()
        .run_until(async {
            let executor = LocalExecutor::new();
            let loader = Loader::new(executor.clone(), Interfaces::default());
            let runtime = Runtime::new_local();
            let saved = Rc::new(RefCell::new(Vec::new()));
            let mut ids = vec![];
            for name in ["owner", "caller"] {
                let slot = saved.clone();
                let component = loader
                    .native(
                        Definition {
                            name: name.into(),
                            backend: "native".into(),
                            source: String::new(),
                            inject: vec![],
                            provide: vec![],
                        },
                        move |ctx, _| {
                            let slot = slot.clone();
                            Box::pin(async move {
                                slot.borrow_mut().push(ctx);
                                Ok(Effect::read(Value::Null))
                            })
                        },
                    )
                    .unwrap();
                ids.push(
                    runtime.insert(component, View::default()).await.unwrap(),
                );
                runtime.settle().await.unwrap();
            }
            let owner = saved.borrow()[0].clone();
            let caller = saved.borrow()[1].clone();
            let effects = Rc::new(Cell::new(0));
            let count = effects.clone();
            let object =
                Object::export(&executor, owner, contract(), move |_, _, _| {
                    let count = count.clone();
                    Box::pin(async move {
                        count.set(count.get() + 1);
                        Ok(Effect::new(
                            Value::String("wrong result".into()),
                            Box::new(move |_| {
                                Box::pin(async move {
                                    count.set(count.get() - 1);
                                    Ok(())
                                })
                            }),
                        ))
                    })
                })
                .unwrap();
            let issuer = object.owner_identity();
            let Value::Object(delegated) = language::bind_value(
                &executor,
                caller.clone(),
                Value::Object(object.clone()),
            )
            .unwrap() else {
                panic!("object proxy required")
            };
            assert_eq!(delegated.owner_identity(), caller.identity());
            assert!(
                delegated.originates_from(&runtime, issuer),
                "语言包装保留签发者，不改变调用保护所属业务代次"
            );
            let fake = Object::export(
                &executor,
                caller.clone(),
                contract(),
                |_, _, _| {
                    Box::pin(async { Ok(Effect::read(Value::Integer(1))) })
                },
            )
            .unwrap();
            assert!(
                !fake.originates_from(&runtime, issuer),
                "相同契约不等于持有原能力"
            );
            let other_runtime = Runtime::new_local();
            assert!(
                !delegated.originates_from(&other_runtime, issuer),
                "不同Runtime中的相同数值ID不能互认"
            );
            other_runtime.shutdown().await.unwrap();
            drop(delegated.pin_live_owner().await.unwrap());
            assert!(matches!(
                object.invoke(&caller, "missing", vec![]).await,
                Err(Error::UnknownMethod(_))
            ));
            assert!(
                object
                    .invoke(&caller, "add", vec![Value::Integer(999)])
                    .await
                    .is_err()
            );
            assert_eq!(effects.get(), 0);
            assert!(matches!(
                object.invoke(&caller, "add", vec![Value::Integer(1)]).await,
                Err(Error::InvalidValue { .. })
            ));
            assert_eq!(effects.get(), 1);
            runtime.retire(ids[0]).await.unwrap();
            runtime.settle().await.unwrap();
            assert!(matches!(
                object.invoke(&caller, "add", vec![Value::Integer(1)]).await,
                Err(Error::Core(composition_core::Error::StaleActivation))
            ));
            assert_eq!(effects.get(), 1);
            runtime.shutdown().await.unwrap();
            assert!(
                delegated.pin_live_owner().await.is_err(),
                "退役代理不能用于新的能力注册"
            );
            assert_eq!(effects.get(), 0);
            executor.close().await.unwrap();
        })
        .await;
}
