//! Lua语言组件的稳定ABI入口；解释器及Lua对象完全留在动态库中
mod context;
mod values;
use composition_compat::language;
use composition_native::{
    Wire,
    sdk::{Module, NativeEffect},
};
use context::Bridge;
use mlua::{Function, Lua};
use std::collections::BTreeMap;
fn error(error: impl std::fmt::Display) -> String {
    error.to_string()
}
pub fn description() -> language::Description {
    language::Description {
        name: "lua".into(),
        limits: [
            "instructions",
            "wall_time_ms",
            "memory_bytes",
            "restricted_globals",
            "no_stdout",
        ]
        .into_iter()
        .map(String::from)
        .collect(),
        options: composition_compat::Shape::Record(BTreeMap::new()),
    }
}
pub fn module() -> Module {
    Module::new(language::contract("lua", 1), |host, method, mut args| {
        Box::pin(async move {
            if method == "describe" {
                return Ok(NativeEffect::read(Wire::String(
                    serde_json::to_string(&description()).map_err(error)?,
                )));
            }
            let Wire::String(input) = args.remove(0) else {
                return Err("无效语言准备参数".into());
            };
            let request: language::Prepare = serde_json::from_str(&input).map_err(error)?;
            request.validate().map_err(error)?;
            description().check(&request).map_err(error)?;
            // 只编译，不能在prepare中执行模块顶层代码
            Lua::new()
                .load(&request.source)
                .set_name(&request.name)
                .into_function()
                .map_err(error)?;
            let factory = host.object(language::factory_contract(), move |host, _, mut args| {
                let request = request.clone();
                Box::pin(async move {
                    let Wire::Host(kernel) = args.remove(0) else {
                        return Err("语言实例缺少宿主Kernel能力".into());
                    };
                    let lua = Lua::new();
                    let imports = std::rc::Rc::new(std::cell::RefCell::new(
                        std::collections::BTreeSet::from([kernel.id]),
                    ));
                    let bridge = Bridge {
                        host,
                        kernel,
                        guests: Default::default(),
                        imports,
                        released: Default::default(),
                    };
                    install_cleanup(&lua, &bridge).await?;
                    let execution = async {
                        configure(&lua, &request.limits)?;
                        let activate: Function = lua
                            .load(&request.source)
                            .set_name(&request.name)
                            .eval_async()
                            .await
                            .map_err(error)?;
                        let values: (mlua::Value, Option<Function>) = context::CALL
                            .scope(bridge.clone(), activate.call_async(bridge.clone()))
                            .await
                            .map_err(error)?;
                        Ok::<_, String>(values)
                    }
                    .await;
                    let (value, inverse) = match execution {
                        Ok(values) => values,
                        Err(error) => return Ok(finish(lua, bridge, Err(error), None)),
                    };
                    // 激活返回的第一个函数是inverse，第二个是continuation；Object不能同时带continuation
                    if let mlua::Value::Function(cleanup) = value {
                        let output = match inverse {
                            Some(next) => {
                                values::callback(&lua, &bridge, next).map(|next| Wire::Variant {
                                    type_name: "composition.activation".into(),
                                    case: "continue".into(),
                                    value: Box::new(next),
                                })
                            }
                            None => Ok(Wire::Null),
                        };
                        return Ok(finish(lua, bridge, output, Some(cleanup)));
                    }
                    if value == mlua::Value::Nil {
                        let output = match inverse {
                            Some(next) => {
                                values::callback(&lua, &bridge, next).map(|next| Wire::Variant {
                                    type_name: "composition.activation".into(),
                                    case: "continue".into(),
                                    value: Box::new(next),
                                })
                            }
                            None => Ok(Wire::Null),
                        };
                        return Ok(finish(lua, bridge, output, None));
                    }
                    if inverse.is_some() {
                        return Ok(finish(
                            lua,
                            bridge,
                            Err("对象返回不能同时指定continuation".into()),
                            None,
                        ));
                    }
                    let output = values::from_lua(&lua, &bridge, value, 0)
                        .map_err(error)
                        .and_then(|output| {
                            if matches!(output,Wire::Guest(ref value)if value.contract.is_some()) {
                                Ok(output)
                            } else {
                                Err("激活需返回逆操作函数或自描述对象".into())
                            }
                        });
                    Ok(finish(lua, bridge, output, None))
                })
            })?;
            Ok(NativeEffect::read(factory))
        })
    })
}
fn configure(lua: &Lua, limits: &language::Limits) -> Result<(), String> {
    limits.validate().map_err(error)?;
    if limits.instructions.is_some() || limits.wall_time_ms.is_some() {
        lua.load("jit.off(); jit.flush()").exec().map_err(error)?;
    }
    if let Some(memory) = limits.memory_bytes {
        lua.set_memory_limit(memory).map_err(error)?;
    }
    if limits.restricted_globals {
        for name in [
            "io", "os", "package", "require", "debug", "jit", "ffi", "dofile", "loadfile",
            "getfenv", "setfenv",
        ] {
            lua.globals().set(name, mlua::Value::Nil).map_err(error)?;
        }
    }
    if limits.no_stdout {
        lua.load("print=function() error('use tool results/progress, not stdout') end")
            .exec()
            .map_err(error)?;
    }
    let instructions = limits.instructions;
    let deadline = limits
        .wall_time_ms
        .map(|ms| std::time::Instant::now() + std::time::Duration::from_millis(ms));
    let count = std::cell::Cell::new(0u64);
    lua.set_global_hook(
        mlua::HookTriggers::new().every_nth_instruction(1000),
        move |_, _| {
            count.set(count.get().saturating_add(1000));
            if instructions.is_some_and(|limit| count.get() > limit)
                || deadline.is_some_and(|deadline| std::time::Instant::now() > deadline)
            {
                return Err(mlua::Error::RuntimeError(
                    "Lua execution budget exceeded".into(),
                ));
            }
            Ok(mlua::VmState::Continue)
        },
    )
    .map_err(error)?;
    Ok(())
}
fn finish(
    lua: Lua,
    bridge: Bridge,
    value: Result<Wire, String>,
    cleanup: Option<Function>,
) -> NativeEffect {
    NativeEffect {
        value,
        undo: cleanup.map(|cleanup| values::inverse(lua, bridge, cleanup)),
    }
}
async fn install_cleanup(lua: &Lua, bridge: &Bridge) -> Result<(), String> {
    let lua = lua.clone();
    let owner = bridge.clone();
    let cleanup = bridge.host.callback(move |host, _| {
        let (lua, bridge) = (lua.clone(), owner.with_host(host));
        Box::pin(async move {
            let guests = std::mem::take(&mut *bridge.guests.borrow_mut());
            for id in guests {
                bridge.host.forget_guest(id);
            }
            let imports = std::mem::take(&mut *bridge.imports.borrow_mut());
            for id in imports {
                bridge.host.release(id).await?;
            }
            lua.gc_collect().map_err(error)?;
            Ok(NativeEffect::read(Wire::Null))
        })
    })?;
    // 必须先于脚本副作用登记，LIFO清理才能在用户逆操作全部结束后释放解释器
    bridge
        .host
        .call(bridge.kernel.id, "defer", vec![cleanup])
        .await?;
    Ok(())
}
