//! 转发保留业务错误、嵌套能力身份与 core 已接管的逆操作。
use composition_compat::*;
use composition_core::{FiberId, Runtime, View};
use proptest::prelude::*;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
};

fn business_error() -> impl Strategy<Value = Error> {
    let detail = proptest::collection::vec(any::<char>(), 0..64)
        .prop_map(|chars| chars.into_iter().collect::<String>());
    prop_oneof![
        Just(Error::Closed),
        detail.clone().prop_map(Error::Script),
        detail.prop_map(Error::InvalidDefinition),
    ]
}

fn contract() -> Contract {
    Contract {
        interface: InterfaceId {
            namespace: "test".into(),
            name: "forward_errors".into(),
            major: 1,
        },
        types: BTreeMap::new(),
        methods: BTreeMap::from([(
            "call".into(),
            Method {
                arguments: vec![],
                output: Shape::Dynamic,
            },
        )]),
    }
}

async fn install_context(
    runtime: &Runtime,
    executor: &LocalExecutor,
    interfaces: Interfaces,
    name: &str,
) -> (FiberId, GuestContext) {
    let saved = Rc::new(RefCell::new(None));
    let slot = saved.clone();
    let loader = Loader::new(executor.clone(), interfaces);
    let component = loader
        .native(
            Definition {
                name: name.into(),
                backend: "native".into(),
                source: String::new(),
                inject: vec![],
                provide: vec![],
            },
            move |context, _| {
                let slot = slot.clone();
                Box::pin(async move {
                    *slot.borrow_mut() = Some(context);
                    Ok(Effect::read(Value::Null))
                })
            },
        )
        .unwrap();
    let id = runtime.insert(component, View::default()).await.unwrap();
    runtime.settle().await.unwrap();
    let context = saved.borrow_mut().take().unwrap();
    (id, context)
}

struct Harness {
    runtime: Runtime,
    executor: LocalExecutor,
    origin: GuestContext,
    origin_id: FiberId,
    wrapper: GuestContext,
    caller: GuestContext,
    caller_id: FiberId,
    grant: CapabilityGrant,
}

impl Harness {
    async fn new() -> Self {
        let runtime = Runtime::new_local();
        let executor = LocalExecutor::new();
        let grant = CapabilityGrant::default();
        let (origin_id, origin) = install_context(
            &runtime,
            &executor,
            Interfaces::default().guarded(grant.clone()).unwrap(),
            "origin",
        )
        .await;
        let (_, wrapper) = install_context(
            &runtime,
            &executor,
            Interfaces::default(),
            "wrapper",
        )
        .await;
        let (caller_id, caller) = install_context(
            &runtime,
            &executor,
            Interfaces::default(),
            "caller",
        )
        .await;
        Self {
            runtime,
            executor,
            origin,
            origin_id,
            wrapper,
            caller,
            caller_id,
            grant,
        }
    }

    fn wrap(&self, object: &Object, retain: bool) -> Object {
        if retain {
            return object
                .retain(&self.executor, self.wrapper.clone(), Rc::new(()))
                .unwrap();
        }
        object
            .forward(&self.executor, self.wrapper.clone())
            .unwrap()
    }

    async fn close(&self) {
        self.runtime.shutdown().await.unwrap();
        self.executor.close().await.unwrap();
        assert_eq!(self.executor.live_endpoints(), 0);
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn business_errors_and_owned_undos_survive_every_layer(
        error in business_error(),
        layers in proptest::collection::vec(any::<bool>(), 1..6),
    ) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
            .block_on(tokio::task::LocalSet::new().run_until(async {
                let harness = Harness::new().await;
                let cleanups = Rc::new(RefCell::new(Vec::new()));
                let (state, failure) = (cleanups.clone(), error.clone());
                let original = Object::export(&harness.executor, harness.origin.clone(),
                    contract(), move |_, _, _| {
                        let (state, failure) = (state.clone(), failure.clone());
                        Box::pin(async move {
                            let index = state.borrow().len();
                            state.borrow_mut().push(0usize);
                            Ok(Effect::failed(failure, Some(Box::new(move |_| {
                                Box::pin(async move {
                                    state.borrow_mut()[index] += 1;
                                    Ok(())
                                })
                            }))))
                        })
                    }).unwrap();
                let mut routes = vec![original.clone(), harness.wrap(&original, false),
                    harness.wrap(&original, true)];
                let mut nested = original.clone();
                for retain in layers {
                    nested = harness.wrap(&nested, retain);
                    routes.push(nested.clone());
                }
                for route in &routes {
                    assert!(route.shares_origin(&original));
                    assert_eq!(route.invoke(&harness.caller, "call", vec![]).await.unwrap_err(), error);
                }
                let accepted = routes.len();
                assert_eq!(*cleanups.borrow(), vec![0; accepted]);
                assert!(matches!(harness.executor.close().await, Err(Error::ResidualEffects(_))));
                harness.runtime.request_dispose(harness.caller_id).unwrap();
                harness.runtime.settle().await.unwrap();
                assert_eq!(*cleanups.borrow(), vec![1; accepted]);
                harness.close().await;
                assert_eq!(*cleanups.borrow(), vec![1; accepted]);
            }));
    }

    #[test]
    fn successful_nested_objects_keep_origin_and_expected_owner(
        payload in any::<u64>(),
        layers in proptest::collection::vec(any::<bool>(), 1..6),
    ) {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
            .block_on(tokio::task::LocalSet::new().run_until(async {
                let harness = Harness::new().await;
                let child = Object::export(&harness.executor, harness.origin.clone(),
                    contract(), move |_, _, _| Box::pin(async move {
                        Ok(Effect::read(Value::Unsigned(payload)))
                    })).unwrap();
                let returned = child.clone();
                let original = Object::export(&harness.executor, harness.origin.clone(),
                    contract(), move |_, _, _| {
                        let child = returned.clone();
                        Box::pin(async move {
                            Ok(Effect::read(Value::Map(ValueMap::from([
                                ("nested".into(), Value::List(vec![Value::Object(child)])),
                            ]))))
                        })
                    }).unwrap();
                let mut routes = vec![(original.clone(), false),
                    (harness.wrap(&original, false), false),
                    (harness.wrap(&original, true), true)];
                let (mut nested, mut retained) = (original.clone(), false);
                for retain in layers {
                    nested = harness.wrap(&nested, retain);
                    retained |= retain;
                    routes.push((nested.clone(), retained));
                }
                for (route, retained) in routes {
                    assert!(route.originates_from(&harness.runtime, harness.origin.identity()));
                    let Value::Map(mut fields) = route.invoke(&harness.caller, "call", vec![]).await.unwrap()
                        else { panic!("nested map expected") };
                    let Some(Value::List(mut values)) = fields.remove("nested")
                        else { panic!("nested list expected") };
                    let Some(Value::Object(object)) = values.pop()
                        else { panic!("nested object expected") };
                    assert!(object.shares_origin(&child));
                    assert!(object.originates_from(&harness.runtime, harness.origin.identity()));
                    assert_eq!(object.owner_identity(), if retained {
                        harness.wrapper.identity()
                    } else { harness.origin.identity() });
                    let Value::Unsigned(actual) = object.invoke(&harness.caller, "call", vec![]).await.unwrap()
                        else { panic!("unsigned payload expected") };
                    assert_eq!(actual, payload);
                }
                harness.close().await;
            }));
    }
}

#[tokio::test]
async fn revoked_origin_remains_typed_through_forward_and_retain() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let harness = Harness::new().await;
            let calls = Rc::new(Cell::new(0));
            let state = calls.clone();
            let original = Object::export(
                &harness.executor,
                harness.origin.clone(),
                contract(),
                move |_, _, _| {
                    let state = state.clone();
                    Box::pin(async move {
                        state.set(state.get() + 1);
                        Ok(Effect::read(Value::Null))
                    })
                },
            )
            .unwrap();
            let forwarded = harness.wrap(&original, false);
            let retained = harness.wrap(&forwarded, true);
            for route in [&original, &forwarded, &retained] {
                route.invoke(&harness.caller, "call", vec![]).await.unwrap();
            }
            assert_eq!(calls.get(), 3);
            harness.grant.revoke();
            for route in [&original, &forwarded, &retained] {
                assert_eq!(
                    route
                        .invoke(&harness.caller, "call", vec![])
                        .await
                        .unwrap_err(),
                    Error::CapabilityRevoked
                );
            }
            assert_eq!(calls.get(), 3);
            harness.close().await;
        })
        .await;
}

#[tokio::test]
async fn retired_origin_rejects_new_calls_through_live_wrappers() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let harness = Harness::new().await;
            let calls = Rc::new(Cell::new(0));
            let state = calls.clone();
            let original = Object::export(
                &harness.executor,
                harness.origin.clone(),
                contract(),
                move |_, _, _| {
                    let state = state.clone();
                    Box::pin(async move {
                        state.set(state.get() + 1);
                        Ok(Effect::read(Value::Null))
                    })
                },
            )
            .unwrap();
            let forwarded = harness.wrap(&original, false);
            let retained = harness.wrap(&forwarded, true);
            retained
                .invoke(&harness.caller, "call", vec![])
                .await
                .unwrap();
            assert_eq!(calls.get(), 1);
            harness.runtime.request_dispose(harness.origin_id).unwrap();
            harness.runtime.settle().await.unwrap();
            assert!(original.pin_live_owner().await.is_err());
            drop(retained.pin_live_owner().await.unwrap());
            let error = original
                .invoke(&harness.caller, "call", vec![])
                .await
                .unwrap_err();
            assert!(matches!(&error, Error::Core(_)));
            for route in [&forwarded, &retained] {
                assert_eq!(
                    route
                        .invoke(&harness.caller, "call", vec![])
                        .await
                        .unwrap_err(),
                    error
                );
            }
            assert_eq!(calls.get(), 1);
            harness.close().await;
        })
        .await;
}
