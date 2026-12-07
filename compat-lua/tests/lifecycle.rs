use composition_compat::*;
use composition_core::{FiberState, Runtime, View};
use composition_lua::LuaJit;
use std::{cell::RefCell, rc::Rc, time::Duration};

#[tokio::test]
async fn objects_created_during_a_call_belong_to_lua_owner_not_rust_caller() {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        use std::collections::BTreeMap;
        let f = Fixture::new().await;
        let contract = Contract {
            interface: InterfaceId {
                namespace: "demo".into(),
                name: "created".into(),
                major: 1,
            },
            types: BTreeMap::new(),
            methods: BTreeMap::from([(
                "get".into(),
                Method {
                    arguments: vec![],
                    output: Shape::String,
                },
            )]),
        };
        f.loader.interfaces().declare_contract(contract).unwrap();
        let source = r#"return function(ctx)
        ctx:provide('test.lua/v1',function(_,caller)
            return caller:object(caller:describe('demo.created/v1'), {
                get=function() return 'owned-by-lua' end
            })
        end)
    end"#;
        let owner =
            f.rt.insert(
                f.loader
                    .load(definition("owner", source, &[], &["test.lua/v1"]))
                    .unwrap(),
                View::default(),
            )
            .await
            .unwrap();
        f.observer().await;
        quiet(&f.rt).await;
        let ctx = f.ctx.borrow().clone().unwrap();
        let Value::Object(object) =
            ctx.call("test.lua/v1", Value::Null).await.unwrap()
        else {
            panic!("expected object");
        };
        let slot = Rc::new(RefCell::new(None));
        let save = slot.clone();
        let client = f
            .loader
            .native(
                definition("independent-client", "", &[], &[]),
                move |ctx, _| {
                    let save = save.clone();
                    Box::pin(async move {
                        *save.borrow_mut() = Some(ctx);
                        Ok(Effect::read(Value::Null))
                    })
                },
            )
            .unwrap();
        f.rt.insert(client, View::default()).await.unwrap();
        quiet(&f.rt).await;
        let independent = slot.borrow().clone().unwrap();
        assert_eq!(
            object
                .invoke(&independent, "get", vec![])
                .await
                .unwrap()
                .string()
                .unwrap(),
            "owned-by-lua"
        );
        f.rt.retire(owner).await.unwrap();
        quiet(&f.rt).await;
        assert!(matches!(
            object.invoke(&independent, "get", vec![]).await,
            Err(Error::Core(composition_core::Error::StaleActivation))
        ));
        f.close().await;
    }
}

#[tokio::test]
async fn captured_lua_proxy_accounts_effects_to_current_caller_not_exporter() {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        use std::{cell::Cell, collections::BTreeMap};
        let f = Fixture::new().await;
        let contract = Contract {
            interface: InterfaceId {
                namespace: "demo".into(),
                name: "effect".into(),
                major: 1,
            },
            types: BTreeMap::new(),
            methods: BTreeMap::from([(
                "acquire".into(),
                Method {
                    arguments: vec![],
                    output: Shape::Null,
                },
            )]),
        };
        let name = f
            .loader
            .interfaces()
            .declare_contract(contract.clone())
            .unwrap();
        let count = Rc::new(Cell::new(0));
        let resource = count.clone();
        let ex = f.ex.clone();
        let provider = f
            .loader
            .native(
                definition("object-owner", "", &[], &[&name]),
                move |ctx, _| {
                    let resource = resource.clone();
                    let ex = ex.clone();
                    let contract = contract.clone();
                    Box::pin(async move {
                        let object = Object::export(
                            &ex,
                            ctx.clone(),
                            contract,
                            move |_, _, _| {
                                let resource = resource.clone();
                                Box::pin(async move {
                                    resource.set(resource.get() + 1);
                                    Ok(Effect::new(
                                        Value::Null,
                                        Box::new(move |_| {
                                            Box::pin(async move {
                                                resource
                                                    .set(resource.get() - 1);
                                                Ok(())
                                            })
                                        }),
                                    ))
                                })
                            },
                        )?;
                        ctx.provide_object(&ex, object).await?;
                        Ok(Effect::read(Value::Null))
                    })
                },
            )
            .unwrap();
        f.rt.insert(provider, View::default()).await.unwrap();
        let lua =
            f.rt.insert(
                f.loader
                    .load(definition(
                        "cached-proxy",
                        r#"return function(ctx)
        local object=ctx:require('demo.effect/v1')
        ctx:provide('test.lua/v1',function() return object:acquire() end)
    end"#,
                        &[&name],
                        &["test.lua/v1"],
                    ))
                    .unwrap(),
                View::default(),
            )
            .await
            .unwrap();
        let observer = f.observer().await;
        quiet(&f.rt).await;
        let ctx = f.ctx.borrow().clone().unwrap();
        ctx.call("test.lua/v1", Value::Null).await.unwrap();
        assert_eq!(count.get(), 1);
        f.rt.retire(observer).await.unwrap();
        let status = quiet(&f.rt).await;
        assert_eq!(status.get(lua).unwrap().state, FiberState::Active);
        assert_eq!(count.get(), 0, "副作用必须跟随当前消费者退役回收");
        f.close().await;
    }
}

#[derive(ComponentValue, Debug, PartialEq)]
pub struct DynamicRecord {
    label: String,
    count: u64,
}
struct DynamicService;
#[component_interface(namespace = "demo", name = "unknown", version = 1)]
impl DynamicService {
    pub async fn echo(&self, value: DynamicRecord) -> Result<DynamicRecord> {
        Ok(value)
    }
}

#[tokio::test]
async fn lua_discovers_native_contract_and_exports_an_equivalent_object() {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        let f = Fixture::new().await;
        let name = f
            .loader
            .interfaces()
            .declare_contract(DynamicService::contract())
            .unwrap();
        let ex = f.ex.clone();
        let native = f
            .loader
            .native(
                definition("native-object", "", &[], &[&name]),
                move |ctx, _| {
                    let ex = ex.clone();
                    Box::pin(async move {
                        let object =
                            Rc::new(DynamicService).export(&ex, ctx.clone())?;
                        ctx.provide_object(&ex, object).await?;
                        Ok(Effect::read(Value::Null))
                    })
                },
            )
            .unwrap();
        f.rt.insert(native, View::default()).await.unwrap();
        let source = r#"return function(ctx)
          local native = ctx:require('demo.unknown/v1')
          local guest = ctx:object(ctx:describe('demo.unknown/v1'), {
            echo=function(args)
              return native:echo(args[1])
            end
          })
          ctx:provide('test.lua/v1',function(value) return guest:echo(value),nil end)
        end"#;
        let id =
            f.rt.insert(
                f.loader
                    .load(definition(
                        "dynamic-consumer",
                        source,
                        &[&name],
                        &["test.lua/v1"],
                    ))
                    .unwrap(),
                View::default(),
            )
            .await
            .unwrap();
        f.observer().await;
        let s = quiet(&f.rt).await;
        assert_eq!(
            s.get(id).unwrap().state,
            FiberState::Active,
            "{:?}",
            s.get(id)
        );
        let ctx = f.ctx.borrow().clone().unwrap();
        let value = DynamicRecord {
            label: "无专用绑定".into(),
            count: u64::MAX,
        };
        let output = ctx
            .call("test.lua/v1", value.into_value().unwrap())
            .await
            .unwrap();
        assert_eq!(DynamicRecord::from_value(output).unwrap().count, u64::MAX);
        f.close().await;
    }
}

#[tokio::test]
async fn unknown_object_methods_are_proxied_both_directions_without_type_bindings()
 {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        use std::collections::BTreeMap;
        let f = Fixture::new().await;
        let contract = Contract {
            interface: InterfaceId {
                namespace: "runtime".into(),
                name: "unknown-object".into(),
                major: 1,
            },
            types: BTreeMap::new(),
            methods: BTreeMap::from([(
                "echo".into(),
                Method {
                    arguments: vec![Shape::Integer {
                        signed: false,
                        bits: 64,
                    }],
                    output: Shape::Integer {
                        signed: false,
                        bits: 64,
                    },
                },
            )]),
        };
        f.loader
            .interfaces()
            .declare_contract(contract.clone())
            .unwrap();
        let source = r#"return function(ctx)
        local guest = ctx:object(ctx:describe('runtime.unknown-object/v1'), {
            echo=function(args)
                return args[1]
            end
        })
        ctx:provide('test.lua/v1', function(value)
            return { value.object:echo(value.number), guest }
        end)
    end"#;
        // 测试代码只依赖通用 Object，不注册这个业务类型的 Lua UserData
        let provider =
            f.rt.insert(
                f.loader
                    .load(definition("objects", source, &[], &["test.lua/v1"]))
                    .unwrap(),
                View::default(),
            )
            .await
            .unwrap();
        f.observer().await;
        let status = quiet(&f.rt).await;
        assert_eq!(
            status.get(provider).unwrap().state,
            FiberState::Active,
            "{:?}",
            status.get(provider)
        );
        let ctx = f.ctx.borrow().clone().unwrap();
        let native =
            Object::export(&f.ex, ctx.clone(), contract, |_, _, mut args| {
                Box::pin(async move { Ok(Effect::read(args.remove(0))) })
            })
            .unwrap();
        let output = ctx
            .call(
                "test.lua/v1",
                Value::Map(composition_compat::ValueMap::from([
                    ("object".into(), Value::Object(native)),
                    ("number".into(), Value::Unsigned(u64::MAX)),
                ])),
            )
            .await
            .unwrap();
        let Value::List(mut values) = output else {
            panic!("expected tuple");
        };
        let Value::Object(guest) = values.pop().unwrap() else {
            panic!("expected guest object");
        };
        assert!(matches!(values[0], Value::Unsigned(u64::MAX)));
        assert!(matches!(
            guest
                .invoke(&ctx, "echo", vec![Value::Unsigned(u64::MAX)])
                .await
                .unwrap(),
            Value::Unsigned(u64::MAX)
        ));
        f.close().await;
    }
}

fn definition(
    name: &str,
    source: &str,
    inject: &[&str],
    provide: &[&str],
) -> Definition {
    Definition {
        name: name.into(),
        backend: "lua".into(),
        source: source.into(),
        inject: inject.iter().map(|s| (*s).into()).collect(),
        provide: provide.iter().map(|s| (*s).into()).collect(),
    }
}
async fn quiet(rt: &Runtime) -> composition_core::Snapshot {
    rt.settle_timeout(Duration::from_secs(3)).await.unwrap()
}

struct Fixture {
    ex: LocalExecutor,
    loader: Loader,
    rt: Runtime,
    values: Rc<RefCell<Vec<Value>>>,
    ctx: Rc<RefCell<Option<GuestContext>>>,
}
impl Fixture {
    async fn new() -> Self {
        let ex = LocalExecutor::new();
        let interfaces = Interfaces::default();
        interfaces.declare("test.sink/v1").unwrap();
        interfaces.declare("test.lua/v1").unwrap();
        let mut loader = Loader::new(ex.clone(), interfaces);
        loader.backend("lua", LuaJit).unwrap();
        let rt = Runtime::new_local();
        let values = Rc::new(RefCell::new(Vec::new()));
        let ctx = Rc::new(RefCell::new(None));
        let (local, output) = (ex.clone(), values.clone());
        let provider = loader
            .native(
                definition("sink", "", &[], &["test.sink/v1"]),
                move |ctx, _| {
                    let (local, output) = (local.clone(), output.clone());
                    Box::pin(async move {
                        let endpoint = local.endpoint(move |_, value| {
                            let output = output.clone();
                            Box::pin(async move {
                                output.borrow_mut().push(value);
                                Ok(Effect::read(Value::Null))
                            })
                        })?;
                        ctx.provide("test.sink/v1", endpoint).await?;
                        Ok(Effect::read(Value::Null))
                    })
                },
            )
            .unwrap();
        rt.insert(provider, View::default()).await.unwrap();
        Self {
            ex,
            loader,
            rt,
            values,
            ctx,
        }
    }
    async fn observer(&self) -> composition_core::FiberId {
        let slot = self.ctx.clone();
        let component = self
            .loader
            .native(
                definition(
                    "observer",
                    "",
                    &["test.lua/v1", "test.sink/v1"],
                    &[],
                ),
                move |ctx, _| {
                    let slot = slot.clone();
                    Box::pin(async move {
                        *slot.borrow_mut() = Some(ctx);
                        Ok(Effect::read(Value::Null))
                    })
                },
            )
            .unwrap();
        self.rt.insert(component, View::default()).await.unwrap()
    }
    async fn close(self) {
        self.rt.shutdown().await.unwrap();
        self.ex.close().await.unwrap();
        assert_eq!(self.ex.live_endpoints(), 0);
    }
}

#[tokio::test]
async fn lua_error_rolls_back_rust_effects_and_does_not_restart_siblings() {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        let f = Fixture::new().await;
        let count = Rc::new(RefCell::new(0));
        let clone = count.clone();
        let local = f.ex.clone();
        // A host-owned effect is visible before Lua throws, and must be reverted.
        let provider = f
            .loader
            .native(
                definition("resource", "", &[], &["test.lua/v1"]),
                move |ctx, _| {
                    let (count, local) = (clone.clone(), local.clone());
                    Box::pin(async move {
                        let endpoint = local.endpoint(move |_, _| {
                            let count = count.clone();
                            Box::pin(async move {
                                *count.borrow_mut() += 1;
                                Ok(Effect::new(
                                    Value::Null,
                                    Box::new(move |_| {
                                        Box::pin(async move {
                                            *count.borrow_mut() -= 1;
                                            Ok(())
                                        })
                                    }),
                                ))
                            })
                        })?;
                        ctx.provide("test.lua/v1", endpoint).await?;
                        Ok(Effect::read(Value::Null))
                    })
                },
            )
            .unwrap();
        let p = f.rt.insert(provider, View::default()).await.unwrap();
        let source = r#"return function(ctx)
            ctx:call('test.lua/v1', 'allocate')
            error('expected failure')
        end"#;
        let failed = f
            .loader
            .load(definition("fails", source, &["test.lua/v1"], &[]))
            .unwrap();
        let id = f.rt.insert(failed, View::default()).await.unwrap();
        let s = quiet(&f.rt).await;
        assert_eq!(s.get(id).unwrap().state, FiberState::Failed);
        assert_eq!(*count.borrow(), 0);
        assert!(
            s.get(id)
                .unwrap()
                .error
                .as_ref()
                .unwrap()
                .to_string()
                .contains("expected failure")
        );
        assert_eq!(quiet(&f.rt).await.get(p).unwrap().epoch, 1);
        f.close().await;
    }
}

#[tokio::test]
async fn result_conversion_failure_keeps_inverse_and_cleanup_failure_remains_faulted()
 {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        let f = Fixture::new().await;
        let source = r#"return function(ctx)
            ctx:provide('test.lua/v1', function(arg, caller)
                return coroutine.create(function() end), function(cleanup)
                    cleanup:call('test.sink/v1', 'undo-ran')
                    error('undo-failed')
                end
            end)
        end"#;
        f.rt.insert(
            f.loader
                .load(definition("provider", source, &[], &["test.lua/v1"]))
                .unwrap(),
            View::default(),
        )
        .await
        .unwrap();
        let observer = f.observer().await;
        quiet(&f.rt).await;
        let ctx = f.ctx.borrow().clone().unwrap();
        assert!(matches!(
            ctx.call("test.lua/v1", Value::Null).await,
            Err(Error::Script(_))
        ));
        f.rt.retire(observer).await.unwrap();
        assert!(matches!(
            f.rt.settle_timeout(Duration::from_secs(3)).await,
            Err(composition_core::Error::Faulted(_))
        ));
        assert_eq!(f.values.borrow()[0].string().unwrap(), "undo-ran");
        assert!(matches!(f.ex.close().await, Err(Error::ResidualEffects(_))));
        assert!(matches!(
            f.rt.shutdown().await,
            Err(composition_core::Error::Faulted(_))
        ));
    }
}

#[tokio::test]
async fn retired_callback_context_is_rejected_and_new_revision_uses_fresh_lua_state()
 {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        let f = Fixture::new().await;
        let def = definition(
            "counter",
            r#"return function(ctx)
                local count=0
                ctx:provide('test.lua/v1', function()
                    count=count+1
                    return count
                end)
            end"#,
            &[],
            &["test.lua/v1"],
        );
        let p =
            f.rt.insert(f.loader.load(def.clone()).unwrap(), View::default())
                .await
                .unwrap();
        let id = f.observer().await;
        quiet(&f.rt).await;
        let old = f.ctx.borrow().clone().unwrap();
        assert!(matches!(
            old.call("test.lua/v1", Value::Null).await.unwrap(),
            Value::Integer(1) | Value::Float(1.0)
        ));
        f.rt.revise(p, f.loader.load(def).unwrap(), View::default())
            .await
            .unwrap();
        quiet(&f.rt).await;
        assert_eq!(f.rt.status().await.unwrap().get(id).unwrap().epoch, 2);
        assert!(matches!(
            old.call("test.lua/v1", Value::Null).await,
            Err(Error::Core(composition_core::Error::StaleActivation))
        ));
        let new = f.ctx.borrow().clone().unwrap();
        assert!(matches!(
            new.call("test.lua/v1", Value::Null).await.unwrap(),
            Value::Integer(1) | Value::Float(1.0)
        ));
        f.close().await;
    }
}

#[tokio::test]
async fn dynamic_definitions_validate_before_loading_and_unavailable_dependencies_stay_inactive()
 {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        let f = Fixture::new().await;
        assert!(matches!(
            f.loader
                .load(definition("syntax", "return function(", &[], &[])),
            Err(Error::Script(_))
        ));
        assert!(matches!(
            f.loader.load(definition(
                "unknown",
                "return function() end",
                &["missing/v1"],
                &[]
            )),
            Err(Error::UnknownInterface(_))
        ));
        assert!(matches!(
            f.loader.load(definition(
                "dup",
                "return function() end",
                &["test.lua/v1", "test.lua/v1"],
                &[]
            )),
            Err(Error::Duplicate(_))
        ));
        let pending =
            f.rt.insert(
                f.loader
                    .load(definition(
                        "pending",
                        "return function() error('must not run') end",
                        &["test.lua/v1"],
                        &[],
                    ))
                    .unwrap(),
                View::default(),
            )
            .await
            .unwrap();
        assert_eq!(
            quiet(&f.rt).await.get(pending).unwrap().state,
            FiberState::Inactive
        );
        let denied =
            f.rt.insert(
                f.loader
                    .load(definition(
                        "denied",
                        "return function(ctx) ctx:call('test.sink/v1','forbidden') end",
                        &[],
                        &[],
                    ))
                    .unwrap(),
                View::default(),
            )
            .await
            .unwrap();
        let s = quiet(&f.rt).await;
        assert_eq!(s.get(denied).unwrap().state, FiberState::Failed);
        assert!(f.values.borrow().is_empty());
        f.close().await;
    }
}

#[tokio::test]
async fn values_roundtrip_without_silent_integer_truncation_or_null_holes() {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        let f = Fixture::new().await;
        let source = r#"return function(ctx)
            ctx:provide('test.lua/v1', function(value)
                return value
            end)
        end"#;
        let echo = f
            .loader
            .load(definition("echo", source, &[], &["test.lua/v1"]))
            .unwrap();
        f.rt.insert(echo, View::default()).await.unwrap();
        f.observer().await;
        quiet(&f.rt).await;
        let ctx = f.ctx.borrow().clone().unwrap();
        let output = ctx
            .call(
                "test.lua/v1",
                Value::List(vec![
                    Value::Null,
                    Value::Bytes(vec![0, 255]),
                    Value::List(vec![]),
                ]),
            )
            .await
            .unwrap();
        let Value::List(items) = output else {
            panic!("expected list")
        };
        assert!(matches!(items[0], Value::Null));
        assert!(matches!(&items[1],Value::Bytes(v) if v==&vec![0,255]));
        assert!(matches!(&items[2],Value::List(v) if v.is_empty()));
        assert!(matches!(
            ctx.call("test.lua/v1", Value::Integer(i64::MAX)).await,
            Ok(Value::Integer(i64::MAX))
        ));
        assert!(matches!(
            ctx.call("test.lua/v1", Value::Unsigned(u64::MAX)).await,
            Ok(Value::Unsigned(u64::MAX))
        ));
        assert!(matches!(
            ctx.call("test.lua/v1", Value::Float(f64::NAN)).await,
            Err(Error::Core(_))
        ));
        f.close().await;
    }
}

#[tokio::test]
async fn escaped_lua_callable_cannot_execute_after_its_owner_epoch_ends() {
    tokio::task::LocalSet::new().run_until(scenario()).await;

    async fn scenario() {
        let f = Fixture::new().await;
        let def = definition(
            "callbacks",
            r#"return function(ctx)
                ctx:provide('test.lua/v1', function()
                    return function()
                        return 'old callback'
                    end
                end)
            end"#,
            &[],
            &["test.lua/v1"],
        );
        let p =
            f.rt.insert(f.loader.load(def.clone()).unwrap(), View::default())
                .await
                .unwrap();
        f.observer().await;
        quiet(&f.rt).await;
        let ctx = f.ctx.borrow().clone().unwrap();
        let callback = ctx
            .call("test.lua/v1", Value::Null)
            .await
            .unwrap()
            .handle()
            .unwrap()
            .clone();
        assert_eq!(
            ctx.invoke(callback.clone(), Value::Null)
                .await
                .unwrap()
                .string()
                .unwrap(),
            "old callback"
        );
        f.rt.revise(p, f.loader.load(def).unwrap(), View::default())
            .await
            .unwrap();
        quiet(&f.rt).await;
        let new = f.ctx.borrow().clone().unwrap();
        assert!(matches!(
            new.invoke(callback, Value::Null).await,
            Err(Error::Core(composition_core::Error::StaleActivation))
        ));
        f.close().await;
    }
}
