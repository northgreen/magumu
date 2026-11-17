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
                            let object = Rc::new(Echo).export(&local, ctx.clone())?;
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
                        inject: vec![name],
                        provide: vec![],
                    },
                    move |ctx, _| {
                        let slot = slot.clone();
                        let interface = interface.clone();
                        Box::pin(async move {
                            let object = ctx.require_object(&interface).await?;
                            let client = EchoClient::new(object.clone(), ctx.clone())?;
                            let output = client
                                .echo(Options {
                                    title: "same object".into(),
                                    count: 7,
                                })
                                .await?;
                            *slot.borrow_mut() = Some((object.identity(), output));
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
