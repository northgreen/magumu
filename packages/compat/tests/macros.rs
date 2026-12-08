//! 用真实Runtime对照原生槽、动态对象和生成客户端，验证同一身份与资源路径
use composition_compat::*;
use composition_core::{Runtime, View};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc};
#[derive(ComponentValue, Debug, PartialEq)]
pub struct Options {
    title: String,
    count: u32,
}
#[derive(ComponentValue, Debug, PartialEq)]
pub enum Choice {
    Empty,
    Pair(String, u64),
    Named { options: Options },
}
#[derive(ComponentValue, Debug, PartialEq)]
struct Recursive {
    label: String,
    next: Option<Box<Recursive>>,
}
struct Echo;
#[derive(ComponentValue, Clone, Default)]
pub struct Limits {
    value: u64,
}
impl composition_core::Metadata for Limits {
    fn merge(&self, outer: &Self) -> Self {
        Self {
            value: self.value + outer.value,
        }
    }
}
struct PolicyService;
#[component_interface(namespace = "test", name = "policy", version = 1)]
impl PolicyService {
    pub fn inspect(&self, ctx: GuestContext) -> Result<u64> {
        let value = ctx
            .metadata()
            .cloned()
            .ok_or(Error::ValueType("metadata"))?;
        Ok(Limits::from_value(value)?.value)
    }
}
const POLICY: composition_core::Key<PolicyService> =
    composition_core::Key::new("policy");
struct PolicyActivation;
impl composition_core::Activation for PolicyActivation {
    fn next(
        &mut self,
        ctx: composition_core::Context,
    ) -> composition_core::BoxFuture<
        '_,
        composition_core::Result<composition_core::Step>,
    > {
        Box::pin(async move {
            ctx.provide(POLICY, PolicyService).await?;
            Ok(composition_core::Step::done())
        })
    }
}
#[tokio::test]
async fn dynamic_views_use_the_native_metadata_merge_and_live_update() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let ex = LocalExecutor::new();
            let interfaces = Interfaces::default();
            let name = interfaces
                .bind_native_with::<PolicyService, Limits>(
                    POLICY,
                    ex.dispatcher(),
                )
                .unwrap();
            let loader = Loader::new(ex.clone(), interfaces);
            let rt = Runtime::new_local();
            let provider = rt
                .insert(
                    composition_core::Component::new(
                        "policy",
                        composition_core::ComponentSpec::new().provide(POLICY),
                        || PolicyActivation,
                    ),
                    View::default(),
                )
                .await
                .unwrap();
            let base = View::default()
                .intercept(POLICY, Limits { value: 2 })
                .unwrap();
            let save = Rc::new(RefCell::new(None));
            let slot = save.clone();
            let interface = name.clone();
            let consumer = loader
                .native(
                    Definition {
                        name: "policy-consumer".into(),
                        backend: "native".into(),
                        source: String::new(),
                        inject: vec![name.clone().into()],
                        provide: vec![],
                    },
                    move |ctx, _| {
                        let slot = slot.clone();
                        let name = interface.clone();
                        Box::pin(async move {
                            let object = ctx.require_object(&name).await?;
                            *slot.borrow_mut() = Some((ctx, object));
                            Ok(Effect::read(Value::Null))
                        })
                    },
                )
                .unwrap();
            let consumer_id = rt.insert(consumer, base.clone()).await.unwrap();
            rt.settle().await.unwrap();
            let (ctx, object) = save.borrow().clone().unwrap();
            let client = PolicyServiceClient::new(object, ctx.clone()).unwrap();
            assert_eq!(client.inspect().await.unwrap(), 2);
            base.update_intercept(POLICY, Limits { value: 7 }).unwrap();
            assert_eq!(client.inspect().await.unwrap(), 7);
            let derived = ctx
                .intercept(
                    &base,
                    &name,
                    Limits { value: 3 }.into_value().unwrap(),
                )
                .unwrap();
            let slot = Rc::new(RefCell::new(None));
            let saved = slot.clone();
            let interface = name.clone();
            rt.insert(
                loader
                    .native(
                        Definition {
                            name: "derived".into(),
                            backend: "native".into(),
                            source: String::new(),
                            inject: vec![name.into()],
                            provide: vec![],
                        },
                        move |ctx, _| {
                            let saved = saved.clone();
                            let name = interface.clone();
                            Box::pin(async move {
                                let object = ctx.require_object(&name).await?;
                                let client =
                                    PolicyServiceClient::new(object, ctx)?;
                                *saved.borrow_mut() =
                                    Some(client.inspect().await?);
                                Ok(Effect::read(Value::Null))
                            })
                        },
                    )
                    .unwrap(),
                derived,
            )
            .await
            .unwrap();
            let status = rt.settle().await.unwrap();
            assert_eq!(*slot.borrow(), Some(10));
            assert_eq!(status.get(provider).unwrap().epoch, 1);
            assert_eq!(status.get(consumer_id).unwrap().epoch, 1);
            rt.shutdown().await.unwrap();
            ex.close().await.unwrap();
        })
        .await;
}
const NATIVE_ECHO: composition_core::Key<Echo> =
    composition_core::Key::new("native.echo");
struct NativeActivation;
impl composition_core::Activation for NativeActivation {
    fn next(
        &mut self,
        ctx: composition_core::Context,
    ) -> composition_core::BoxFuture<
        '_,
        composition_core::Result<composition_core::Step>,
    > {
        Box::pin(async move {
            ctx.provide(NATIVE_ECHO, Echo).await?;
            Ok(composition_core::Step::done())
        })
    }
}
#[tokio::test]
async fn existing_typed_key_is_not_duplicated_for_dynamic_consumers() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let ex = LocalExecutor::new();
            let interfaces = Interfaces::default();
            let name = interfaces
                .bind_native(NATIVE_ECHO, ex.dispatcher())
                .unwrap();
            let loader = Loader::new(ex.clone(), interfaces);
            let rt = Runtime::new_local();
            let provider = rt
                .insert(
                    composition_core::Component::new(
                        "existing-native",
                        composition_core::ComponentSpec::new()
                            .provide(NATIVE_ECHO),
                        || NativeActivation,
                    ),
                    View::default(),
                )
                .await
                .unwrap();
            let result = Rc::new(RefCell::new(None));
            let save = result.clone();
            rt.insert(
                loader
                    .native(
                        Definition {
                            name: "dynamic".into(),
                            backend: "native".into(),
                            source: String::new(),
                            inject: vec![name.clone().into()],
                            provide: vec![],
                        },
                        move |ctx, _| {
                            let name = name.clone();
                            let save = save.clone();
                            Box::pin(async move {
                                let object = ctx.require_object(&name).await?;
                                let client = EchoClient::new(object, ctx)?;
                                *save.borrow_mut() = Some(
                                    client
                                        .echo(Options {
                                            title: "original service".into(),
                                            count: 9,
                                        })
                                        .await?,
                                );
                                Ok(Effect::read(Value::Null))
                            })
                        },
                    )
                    .unwrap(),
                View::default(),
            )
            .await
            .unwrap();
            let snapshot = rt.settle().await.unwrap();
            assert_eq!(result.borrow().as_ref().unwrap().count, 9);
            assert_eq!(snapshot.get(provider).unwrap().epoch, 1);
            rt.shutdown().await.unwrap();
            ex.close().await.unwrap();
        })
        .await;
}
#[component_interface(namespace = "test", name = "echo", version = 1)]
impl Echo {
    pub async fn echo(&self, options: Options) -> Result<Options> {
        Ok(options)
    }
    pub fn choose(&self, choice: Choice) -> Result<Choice> {
        Ok(choice)
    }
}
#[test]
fn same_interface_identity_rejects_different_contracts() {
    let interfaces = Interfaces::default();
    let c = Echo::contract();
    let name = interfaces.declare_contract(c.clone()).unwrap();
    assert_eq!(interfaces.declare_contract(c.clone()).unwrap(), name);
    let mut conflicting = c;
    conflicting.methods.remove("choose");
    assert!(matches!(
        interfaces.declare_contract(conflicting),
        Err(Error::ContractMismatch(_))
    ));
}
#[tokio::test]
async fn typed_and_dynamic_clients_resolve_the_same_registered_object() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let executor = LocalExecutor::new();
            let interfaces = Interfaces::default();
            let name = interfaces.declare_contract(Echo::contract()).unwrap();
            let loader = Loader::new(executor.clone(), interfaces);
            let rt = Runtime::new_local();
            let local = executor.clone();
            let provider = loader
                .native(
                    Definition {
                        name: "provider".into(),
                        backend: "native".into(),
                        source: String::new(),
                        inject: vec![],
                        provide: vec![name.clone()],
                    },
                    move |ctx, _| {
                        let local = local.clone();
                        Box::pin(async move {
                            let object =
                                Rc::new(Echo).export(&local, ctx.clone())?;
                            ctx.provide_object(&local, object).await?;
                            Ok(Effect::read(Value::Null))
                        })
                    },
                )
                .unwrap();
            rt.insert(provider, View::default()).await.unwrap();
            let save = Rc::new(RefCell::new(None));
            let slot = save.clone();
            let interface = name.clone();
            let consumer = loader
                .native(
                    Definition {
                        name: "consumer".into(),
                        backend: "native".into(),
                        source: String::new(),
                        inject: vec![name.into()],
                        provide: vec![],
                    },
                    move |ctx, _| {
                        let slot = slot.clone();
                        let interface = interface.clone();
                        Box::pin(async move {
                            let object = ctx.require_object(&interface).await?;
                            let client =
                                EchoClient::new(object.clone(), ctx.clone())?;
                            let output = client
                                .echo(Options {
                                    title: "same object".into(),
                                    count: 7,
                                })
                                .await?;
                            *slot.borrow_mut() =
                                Some((object.identity(), output));
                            Ok(Effect::read(Value::Null))
                        })
                    },
                )
                .unwrap();
            rt.insert(consumer, View::default()).await.unwrap();
            rt.settle().await.unwrap();
            assert_eq!(save.borrow().as_ref().unwrap().1.count, 7);
            rt.shutdown().await.unwrap();
            executor.close().await.unwrap();
        })
        .await;
}
#[test]
fn derive_preserves_records_enums_and_recursive_descriptors() {
    let mut types = BTreeMap::new();
    let shape = Choice::shape(&mut types);
    let mut c = Echo::contract();
    assert!(matches!(shape, Shape::Ref(_)));
    c.types.extend(types);
    c.validate().unwrap();
    for value in [
        Choice::Empty,
        Choice::Pair("精确整数".into(), u64::MAX),
        Choice::Named {
            options: Options {
                title: "window".into(),
                count: 2,
            },
        },
    ] {
        let expected = format!("{value:?}");
        let converted = value.into_value().unwrap();
        c.check_arguments("choose", std::slice::from_ref(&converted))
            .unwrap();
        assert_eq!(
            format!("{:?}", Choice::from_value(converted).unwrap()),
            expected
        );
    }
    let mut types = BTreeMap::new();
    Recursive::shape(&mut types);
    let mut c = Echo::contract();
    c.types.extend(types);
    c.validate().unwrap();
    let tree = Recursive {
        label: "root".into(),
        next: Some(Box::new(Recursive {
            label: "leaf".into(),
            next: None,
        })),
    };
    let expected = format!("{tree:?}");
    assert_eq!(
        format!(
            "{:?}",
            Recursive::from_value(tree.into_value().unwrap()).unwrap()
        ),
        expected
    );
}
#[tokio::test]
async fn attribute_generates_contract_and_checked_dispatch() {
    tokio::task::LocalSet::new()
        .run_until(async {
            let executor = LocalExecutor::new();
            let loader = Loader::new(executor.clone(), Interfaces::default());
            let runtime = Runtime::new_local();
            let slot = Rc::new(RefCell::new(None));
            let save = slot.clone();
            runtime
                .insert(
                    loader
                        .native(
                            Definition {
                                name: "macro".into(),
                                backend: "native".into(),
                                source: String::new(),
                                inject: vec![],
                                provide: vec![],
                            },
                            move |ctx, _| {
                                let save = save.clone();
                                Box::pin(async move {
                                    *save.borrow_mut() = Some(ctx);
                                    Ok(Effect::read(Value::Null))
                                })
                            },
                        )
                        .unwrap(),
                    View::default(),
                )
                .await
                .unwrap();
            runtime.settle().await.unwrap();
            let ctx = slot.borrow().clone().unwrap();
            let object = Rc::new(Echo).export(&executor, ctx.clone()).unwrap();
            let result = object
                .invoke(
                    &ctx,
                    "echo",
                    vec![
                        Options {
                            title: "new type".into(),
                            count: 42,
                        }
                        .into_value()
                        .unwrap(),
                    ],
                )
                .await
                .unwrap();
            assert_eq!(Options::from_value(result).unwrap().count, 42);
            runtime.shutdown().await.unwrap();
            executor.close().await.unwrap();
        })
        .await;
}
