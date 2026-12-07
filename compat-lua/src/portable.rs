//! Lua语言组件的稳定ABI入口；解释器及Lua对象完全留在动态库中
//!
//! 与静态 LuaJit 不同，这里只通过显式委托的 Kernel 能力操作宿主。
//! Prepare 保存源码并只编译语法，Instantiate 创建 VM；VM 释放先 defer 登记，
//! 用户逆操作后登记，按 LIFO 保证释放对象表之前清理所有脚本副作用
mod backend;
mod call_scope;
mod context;
mod values;
use composition_compat::language;
use composition_native::{
    Wire,
    sdk::{Host, Module, NativeEffect},
};
use context::Bridge;
use mlua::{Function, Lua};
use std::collections::BTreeMap;
fn error(error: impl std::fmt::Display) -> String {
    error.to_string()
}
/// 声明语言名、所需限制能力及空 options schema，不创建 VM 或执行脚本
pub fn description() -> language::Description {
    language::Description {
        name: "lua".into(),
        limits: language::Limits::tool().required(),
        options: language::OptionsSchema::Record(BTreeMap::new()),
    }
}
/// 创建 ABI 根模块，导出 LanguageBackend/v2；工厂实例的 VM 由 Kernel 管理清理
pub fn module() -> Module {
    backend::module()
}
/// 编译工厂每次创建独立VM；清理先登记，脚本逆操作按LIFO先完成
async fn instantiate(
    host: Host,
    kernel: composition_native::Capability,
    request: language::Prepare,
    inputs: Wire,
) -> Result<NativeEffect, String> {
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
        call: Default::default(),
    };
    install_cleanup(&lua, &bridge).await?;
    let execution = activate(&lua, &bridge, &request, inputs).await;
    let (value, inverse) = match execution {
        Ok(values) => values,
        Err(error) => return Ok(finish(lua, bridge, Err(error), None)),
    };
    Ok(activation_result(lua, bridge, value, inverse))
}
/// 顶层求值与激活都在实例化阶段发生，并共享同一个执行预算
async fn activate(
    lua: &Lua,
    bridge: &Bridge,
    request: &language::Prepare,
    inputs: Wire,
) -> Result<(mlua::Value, Option<Function>), String> {
    configure(lua, &request.limits)?;
    let activate: Function = lua
        .load(&request.source)
        .set_name(&request.name)
        .eval_async()
        .await
        .map_err(error)?;
    let inputs = values::to_lua(lua, bridge, inputs, 0).map_err(error)?;
    bridge
        .call
        .scope(
            bridge.host.clone(),
            activate.call_async((bridge.clone(), inputs)),
        )
        .await
        .map_err(error)
}
/// 激活首函数是inverse、次函数是continuation；转换失败仍保留inverse
fn activation_result(
    lua: Lua,
    bridge: Bridge,
    value: mlua::Value,
    inverse: Option<Function>,
) -> NativeEffect {
    if let mlua::Value::Function(cleanup) = value {
        let output = continuation(&lua, &bridge, inverse);
        return finish(lua, bridge, output, Some(cleanup));
    }
    if value == mlua::Value::Nil {
        let output = continuation(&lua, &bridge, inverse);
        return finish(lua, bridge, output, None);
    }
    if inverse.is_some() {
        return finish(
            lua,
            bridge,
            Err("对象返回不能同时指定continuation".into()),
            None,
        );
    }
    let output = values::from_lua(&lua, &bridge, value, 0)
        .map_err(error)
        .and_then(|output| {
            if matches!(
                output,
                Wire::Guest(ref value) if value.contract.is_some()
            ) || matches!(&output, Wire::List(objects) if objects.iter().all(
                |object| matches!(object, Wire::Guest(value) if value.contract.is_some())
            )) {
                Ok(output)
            } else {
                Err("激活需返回逆操作函数、自描述对象或对象列表".into())
            }
        });
    finish(lua, bridge, output, None)
}
/// 下一阶段只返回端点，交由内核调度，不能在当前激活内部循环执行
fn continuation(
    lua: &Lua,
    bridge: &Bridge,
    next: Option<Function>,
) -> Result<Wire, String> {
    match next {
        Some(next) => {
            values::callback(lua, bridge, next).map(|next| Wire::Variant {
                type_name: "composition.activation".into(),
                case: "continue".into(),
                value: Box::new(next),
            })
        }
        None => Ok(Wire::Null),
    }
}
/// 限额在顶层求值前一次性安装，回调不会重置累计指令数或截止时间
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
            "io", "os", "package", "require", "debug", "jit", "ffi", "dofile",
            "loadfile", "getfenv", "setfenv",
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
    let deadline = limits.wall_time_ms.map(|ms| {
        std::time::Instant::now() + std::time::Duration::from_millis(ms)
    });
    let count = std::cell::Cell::new(0u64);
    lua.set_global_hook(
        // 使用全局 hook 让 mlua 创建的 async 协程也受同一 VM 预算约束
        mlua::HookTriggers::new().every_nth_instruction(1000),
        move |_, _| {
            count.set(count.get().saturating_add(1000));
            if instructions.is_some_and(|limit| count.get() > limit)
                || deadline.is_some_and(|deadline| {
                    std::time::Instant::now() > deadline
                })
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
/// 结果与脚本逆操作分别保留；Err 不得抹去必须由内核登记的清理责任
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
        Box::pin(cleanup_vm(lua, bridge))
    })?;
    // 必须先于脚本副作用登记，LIFO清理才能在用户逆操作全部结束后释放解释器
    bridge
        .host
        .call(bridge.kernel.id, "defer", vec![cleanup])
        .await?;
    Ok(())
}

/// 只在用户逆操作全部完成后撤销对象表和宿主能力，避免解释器先于代码租约释放。
async fn cleanup_vm(lua: Lua, bridge: Bridge) -> Result<NativeEffect, String> {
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
}
