//! Rust/LuaJIT 双向调用与同线程资源回收示例
//!
//! LocalExecutor 拥有回调端点，core 拥有依赖和逆操作，脚本只获明确 inject 服务
//! cargo run -p core --example lua；先关闭 runtime，再关闭 executor 并断言归零
use composition_compat::{
    Definition, Effect, Error, GuestContext, Interfaces, Loader, LocalExecutor,
    Result, Value,
};
use composition_core::{Runtime, View};
use composition_lua::LuaJit;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
    thread,
};

/// 将示例固定服务表转换为公开 Definition，不访问私有内核模块
fn definition(
    name: &str,
    backend: &str,
    source: &str,
    inject: &[&str],
    provide: &[&str],
) -> Definition {
    Definition {
        name: name.into(),
        backend: backend.into(),
        source: source.into(),
        inject: inject.iter().map(|s| (*s).into()).collect(),
        provide: provide.iter().map(|s| (*s).into()).collect(),
    }
}
/// 事件示例的纯数据协议；只有订阅请求携带回调句柄
fn request(op: &str, callback: Option<Value>) -> Value {
    let mut map = BTreeMap::from([("op".into(), Value::String(op.into()))]);
    if let Some(callback) = callback {
        map.insert("callback".into(), callback);
    }
    Value::Map(map.into())
}
/// 依次装配、调用、退役和替换，断言线程身份与真实清理效果
async fn demo() -> Result<()> {
    let owner = thread::current().id();
    let executor = LocalExecutor::new();
    let interfaces = Interfaces::default();
    for name in ["demo.events/v1", "demo.log/v1", "demo.greeter/v1"] {
        interfaces.declare(name)?;
    }
    let mut loader = Loader::new(executor.clone(), interfaces);
    loader.backend("luajit", LuaJit)?;
    let runtime = Runtime::new_local();
    let log = Rc::new(RefCell::new(Vec::<String>::new()));
    let callbacks = Rc::new(RefCell::new(BTreeMap::new()));
    let next = Rc::new(Cell::new(0_u64));

    let (ex, output) = (executor.clone(), log.clone());
    let logger = loader.native(
        definition("rust-log", "native", "", &[], &["demo.log/v1"]),
        move |ctx, _| {
            let (ex, output) = (ex.clone(), output.clone());
            Box::pin(async move {
                let endpoint = ex.endpoint(move |_, value| {
                    assert_eq!(thread::current().id(), owner);
                    let output = output.clone();
                    Box::pin(async move {
                        let text = value.string()?.to_owned();
                        println!("{text}");
                        output.borrow_mut().push(text);
                        Ok(Effect::read(Value::Null))
                    })
                })?;
                ctx.provide("demo.log/v1", endpoint).await?;
                Ok(Effect::read(Value::Null))
            })
        },
    )?;
    runtime.insert(logger, View::default()).await?;

    let (ex, entries, ids) =
        (executor.clone(), callbacks.clone(), next.clone());
    let events = loader.native(
        definition("rust-events", "native", "", &[], &["demo.events/v1"]),
        move |ctx, _| {
            let (ex, entries, ids) = (ex.clone(), entries.clone(), ids.clone());
            Box::pin(async move {
                let endpoint = ex.endpoint(move |ctx, value| {
                    assert_eq!(thread::current().id(), owner);
                    let (entries, ids) = (entries.clone(), ids.clone());
                    Box::pin(async move {
                        let Value::Map(args) = value else {
                            return Err(Error::ValueType("event request map"));
                        };
                        let op = args
                            .get("op")
                            .ok_or(Error::ValueType("op"))?
                            .string()?;
                        match op {
                            "subscribe" => {
                                let callback = args
                                    .get("callback")
                                    .ok_or(Error::ValueType("callback"))?
                                    .handle()?
                                    .clone();
                                let id = ids.get();
                                ids.set(id + 1);
                                entries.borrow_mut().insert(id, callback);
                                Ok(Effect::new(
                                    Value::Null,
                                    Box::new(move |_| {
                                        Box::pin(async move {
                                            entries.borrow_mut().remove(&id);
                                            Ok(())
                                        })
                                    }),
                                ))
                            }
                            "fire" => {
                                // 先复制句柄并结束 RefCell 借用，再 await 跨语言回调
                                let callbacks = entries
                                    .borrow()
                                    .values()
                                    .cloned()
                                    .collect::<Vec<_>>();
                                for callback in &callbacks {
                                    ctx.invoke(
                                        callback.clone(),
                                        Value::String("event".into()),
                                    )
                                    .await?;
                                }
                                Ok(Effect::read(Value::Integer(
                                    callbacks.len() as i64,
                                )))
                            }
                            _ => Err(Error::ValueType("known event op")),
                        }
                    })
                })?;
                ctx.provide("demo.events/v1", endpoint).await?;
                Ok(Effect::read(Value::Null))
            })
        },
    )?;
    runtime.insert(events, View::default()).await?;
    let greeter_definition = definition(
        "lua-greeter",
        "luajit",
        include_str!("lua/greeter.lua"),
        &[],
        &["demo.greeter/v1"],
    );
    let greeter = runtime
        .insert(loader.load(greeter_definition.clone())?, View::default())
        .await?;
    let a = runtime
        .insert(
            loader.load(definition(
                "lua-A",
                "luajit",
                include_str!("lua/listener.lua"),
                &["demo.events/v1", "demo.log/v1"],
                &[],
            ))?,
            View::default(),
        )
        .await?;

    let saved = Rc::new(RefCell::new(None::<GuestContext>));
    let (ex, slot, output) = (executor.clone(), saved.clone(), log.clone());
    let b = loader.native(
        definition(
            "rust-B",
            "native",
            "",
            &["demo.events/v1", "demo.log/v1", "demo.greeter/v1"],
            &[],
        ),
        move |ctx, _| {
            let (ex, slot, output) = (ex.clone(), slot.clone(), output.clone());
            Box::pin(async move {
                let callback = ex.endpoint(move |_, value| {
                    assert_eq!(thread::current().id(), owner);
                    let output = output.clone();
                    Box::pin(async move {
                        output.borrow_mut().push(format!(
                            "Rust B received {}",
                            value.string()?
                        ));
                        Ok(Effect::read(Value::Null))
                    })
                })?;
                ctx.call(
                    "demo.events/v1",
                    request("subscribe", Some(Value::Handle(callback))),
                )
                .await?;
                *slot.borrow_mut() = Some(ctx);
                Ok(Effect::read(Value::Null))
            })
        },
    )?;
    let b = runtime.insert(b, View::default()).await?;
    runtime.settle().await?;
    let ctx = saved.borrow().clone().unwrap();
    let greeting = ctx
        .call("demo.greeter/v1", Value::String("Rust".into()))
        .await?;
    assert!(greeting.string()?.starts_with("hello Rust from LuaJIT"));
    assert!(matches!(
        ctx.call("demo.events/v1", request("fire", None)).await?,
        Value::Integer(2)
    ));
    runtime.retire(a).await?;
    runtime.settle().await?;
    assert_eq!(callbacks.borrow().len(), 1);
    assert_eq!(runtime.status().await?.get(b).unwrap().epoch, 1);
    assert!(matches!(
        ctx.call("demo.events/v1", request("fire", None)).await?,
        Value::Integer(1)
    ));
    runtime
        .revise(greeter, loader.load(greeter_definition)?, View::default())
        .await?;
    runtime.settle().await?;
    assert_eq!(runtime.status().await?.get(b).unwrap().epoch, 2);
    let ctx = saved.borrow().clone().unwrap();
    assert!(
        ctx.call("demo.greeter/v1", Value::String("again".into()))
            .await?
            .string()?
            .contains("LuaJIT")
    );
    // 逆操作仍需调用端点，必须先让 core 清理完监听再关闭执行器
    runtime.shutdown().await?;
    assert!(callbacks.borrow().is_empty());
    assert!(log.borrow().iter().any(|s| s == "Lua A cleanup"));
    executor.close().await?;
    assert_eq!(executor.live_endpoints(), 0);
    println!(
        concat!(
            "same thread {:?}: Rust -> LuaJIT -> Rust; ",
            "0 listeners, 0 endpoints after shutdown",
        ),
        owner
    );
    Ok(())
}
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    tokio::task::LocalSet::new().run_until(demo()).await
}

#[cfg(test)]
mod tests {
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn rust_and_luajit_cooperate_on_the_localset_owner() {
        tokio::task::LocalSet::new()
            .run_until(super::demo())
            .await
            .unwrap();
    }
}
