//! 静态嵌入式 LuaJIT 后端：以 GuestContext 直接调用兼容层，不跨原生 ABI
//!
//! 每次激活创建新 VM，函数/对象保留所属代码代次，副作用记在真实调用者上。
//! Lua 对象不实现 Send，只在 LocalSet 所属线程访问；后端执行可信代码，
//! 不是安全沙箱。独立 cdylib 的显式 Kernel 代理实现在 portable 模块
mod object;
pub mod portable;
mod requirements;
mod value;
use composition_compat::{
    Backend, ComponentValue, Definition, Effect, Endpoint, Error, GuestContext,
    LocalExecutor, Result, Value,
};
use mlua::{Function, Lua, UserData, UserDataMethods};
use std::rc::Rc;

/// 为可信脚本设置协作式指令/时间限制，并禁用 JIT 以保证计数 hook 可观察
///
/// 每次激活独立计数，时限从 VM 配置起算，不随长生命周期调用续期。
/// 固定内存上限为 16 MiB；预算不能抢占阻塞的原生调用，不作为安全沙箱
pub struct BoundedLuaJit {
    /// 每个 VM 的累计指令上限，hook 每 1000 条指令检查
    pub instruction_limit: u64,
    /// 每个 VM 从配置开始的总时限，hook 触发时检查
    pub timeout: std::time::Duration,
}
impl Backend for BoundedLuaJit {
    fn load(
        &self,
        executor: &LocalExecutor,
        definition: &Definition,
    ) -> Result<Endpoint> {
        load(
            executor,
            definition,
            Some((self.instruction_limit, self.timeout)),
        )
    }
}

/// 无显式预算的可信 LuaJIT 后端，load 仅编译语法，激活时才执行顶层代码
///
/// 每次激活创建独立状态；语法及执行错误返回兼容层 Error，穿过 Lua 栈的
/// 宿主错误保留原类型。受限工具应显式选择 BoundedLuaJit
#[derive(Default)]
pub struct LuaJit;
impl Backend for LuaJit {
    fn load(
        &self,
        executor: &LocalExecutor,
        definition: &Definition,
    ) -> Result<Endpoint> {
        load(executor, definition, None)
    }
}
fn load(
    executor: &LocalExecutor,
    definition: &Definition,
    budget: Option<(u64, std::time::Duration)>,
) -> Result<Endpoint> {
    // 注册只检查语法；顶层代码必须等到拥有真实调用上下文的激活阶段执行
    Lua::new()
        .load(&definition.source)
        .set_name(&definition.name)
        .into_function()
        .map_err(script)?;
    let source = Rc::new(definition.source.clone());
    let name = definition.name.clone();
    let executor_clone = executor.clone();
    executor.endpoint(move |context, _| {
        let source = source.clone();
        let name = name.clone();
        let executor = executor_clone.clone();
        Box::pin(activate_guest(source, name, executor, context, budget))
    })
}

/// VM与导出函数由同一激活持有；清理context只负责逆操作记账，不改变代码owner。
async fn activate_guest(
    source: Rc<String>,
    name: String,
    executor: LocalExecutor,
    context: GuestContext,
    budget: Option<(u64, std::time::Duration)>,
) -> Result<Effect> {
    let lua = Lua::new();
    configure_budget(&lua, budget)?;
    let activate: Function = lua
        .load(source.as_str())
        .set_name(&name)
        .eval_async()
        .await
        .map_err(script)?;
    let guest = LuaContext {
        owner: context.clone(),
        context,
        executor: executor.clone(),
    };
    let guest_owner = guest.owner.clone();
    let (first, continuation): (mlua::Value, Option<Function>) =
        value::in_call(guest.clone(), activate.call_async(guest))
            .await
            .map_err(script)?;
    let inverse = match first {
        mlua::Value::UserData(_) => {
            if continuation.is_some() {
                return Err(Error::Script(
                    "对象返回不能同时指定continuation".into(),
                ));
            }
            let output =
                value::from_lua(&lua, &executor, &guest_owner, first, 0)
                    .map_err(script)?;
            if !matches!(output, Value::Object(_)) {
                return Err(Error::Script(
                    "激活返回的userdata必须是自描述Object".into(),
                ));
            }
            return Ok(Effect::read(output));
        }
        mlua::Value::Nil => None,
        mlua::Value::Function(function) => Some(function),
        _ => {
            return Err(Error::Script(
                "激活需返回逆操作函数或自描述Object".into(),
            ));
        }
    };
    let output = match continuation {
        Some(function) => Value::Variant {
            type_name: "composition.activation".into(),
            case: "continue".into(),
            value: Box::new(Value::Handle(value::function_endpoint(
                &lua,
                &executor,
                guest_owner.clone(),
                function,
            )?)),
        },
        None => Value::Null,
    };
    match inverse {
        None => Ok(Effect::read(output)),
        Some(inverse) => Ok(Effect::new(
            output,
            Box::new(move |context| {
                Box::pin(async move {
                    let bridge = LuaContext {
                        owner: context.clone(),
                        context,
                        executor,
                    };
                    value::in_call(
                        bridge.clone(),
                        inverse.call_async::<()>(bridge),
                    )
                    .await
                    .map_err(script)
                })
            }),
        )),
    }
}

/// 每个VM独立计数；子组件继承限制配置，不共享父VM的可变计数器。
fn configure_budget(
    lua: &Lua,
    budget: Option<(u64, std::time::Duration)>,
) -> Result<()> {
    lua.set_app_data(ExecutionBudget(budget));
    let Some((instructions, timeout)) = budget else {
        return Ok(());
    };
    lua.load("jit.off(); jit.flush()").exec().map_err(script)?;
    lua.set_memory_limit(16 * 1024 * 1024).map_err(script)?;
    for name in [
        "io", "os", "package", "require", "debug", "jit", "ffi", "dofile",
        "loadfile", "getfenv", "setfenv",
    ] {
        lua.globals().set(name, mlua::Value::Nil).map_err(script)?;
    }
    let count = std::cell::Cell::new(0_u64);
    let deadline = std::time::Instant::now() + timeout;
    lua.set_global_hook(
        // mlua 的 async 协程会创建 Lua 线程，只有 global hook 能继承预算；
        // coroutine 库同时是异步桥的依赖，不能按危险全局项一起删除
        mlua::HookTriggers::new().every_nth_instruction(1000),
        move |_, _| {
            count.set(count.get() + 1000);
            if count.get() > instructions
                || std::time::Instant::now() > deadline
            {
                return Err(mlua::Error::RuntimeError(
                    "Lua execution budget exceeded".into(),
                ));
            }
            Ok(mlua::VmState::Continue)
        },
    )
    .map_err(script)
}

#[derive(Clone)]
/// 同时保留副作用调用者与代码 owner，不能把消费者目录泄露给回调
pub(crate) struct LuaContext {
    /// 本次调用者负责副作用记账，owner负责代码代次与可见目录。
    pub context: GuestContext,
    pub owner: GuestContext,
    pub executor: LocalExecutor,
}
#[derive(Clone)]
struct LuaView(composition_core::View);
impl UserData for LuaView {}
#[derive(Clone)]
struct Child(composition_core::FiberId);
impl UserData for Child {}
#[derive(Clone, Copy)]
struct ExecutionBudget(Option<(u64, std::time::Duration)>);
impl UserData for LuaContext {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        // 数据构造/反射是同步方法；require/call/provide 等内核操作使用异步
        // 方法。先克隆 userdata 里的句柄再 await，避免借用跨重入调用
        methods.add_method("json_decode", |lua, this, input: String| {
            let value = composition_compat::json_decode(&input)
                .map_err(mlua::Error::external)?;
            value::to_lua(lua, value, this, 0)
        });
        methods.add_method("json_encode", |lua, this, input: mlua::Value| {
            let value =
                value::from_lua(lua, &this.executor, &this.owner, input, 0)?;
            composition_compat::json_encode(value)
                .map_err(mlua::Error::external)
        });
        methods.add_method("continue", |lua, this, function: Function| {
            let endpoint = value::function_endpoint(
                lua,
                &this.executor,
                this.owner.clone(),
                function,
            )
            .map_err(mlua::Error::external)?;
            value::to_lua(
                lua,
                Value::Variant {
                    type_name: "composition.activation".into(),
                    case: "continue".into(),
                    value: Box::new(Value::Handle(endpoint)),
                },
                this,
                0,
            )
        });
        methods
            .add_method("view", |_, this, ()| Ok(LuaView(this.context.view())));
        methods.add_method(
            "isolate",
            |_, this, (view, interface): (mlua::AnyUserData, String)| {
                Ok(LuaView(
                    this.context
                        .isolate(
                            &view.borrow::<LuaView>()?.0,
                            &interface,
                            composition_core::RealmId::new(),
                        )
                        .map_err(mlua::Error::external)?,
                ))
            },
        );
        methods.add_async_method(
            "spawn",
            |lua,
             this,
             (name, source, inject, provide, view): (
                String,
                String,
                mlua::Table,
                Vec<String>,
                Option<mlua::AnyUserData>,
            )| async move {
                let view = view
                    .map(|v| v.borrow::<LuaView>().map(|v| v.0.clone()))
                    .transpose()?
                    .unwrap_or_else(|| this.context.view());
                let definition = Definition {
                    name,
                    source,
                    backend: "lua".into(),
                    inject: requirements::parse(inject)?,
                    provide,
                };
                let budget =
                    lua.app_data_ref::<ExecutionBudget>().and_then(|b| b.0);
                let endpoint = load(&this.executor, &definition, budget)
                    .map_err(mlua::Error::external)?;
                let loader = composition_compat::Loader::new(
                    this.executor.clone(),
                    this.context.interfaces(),
                );
                let component = loader
                    .from_factory(definition, endpoint)
                    .map_err(mlua::Error::external)?;
                this.context
                    .spawn(component, view)
                    .await
                    .map(Child)
                    .map_err(mlua::Error::external)
            },
        );
        methods.add_async_method(
            "retire",
            |_, this, child: mlua::AnyUserData| async move {
                let child = child.borrow::<Child>()?.0;
                this.context
                    .retire_child(child)
                    .await
                    .map_err(mlua::Error::external)
            },
        );
        methods.add_method(
            "record",
            |lua, this, (type_name, fields): (String, mlua::Table)| {
                let Value::Map(fields) = value::from_lua(
                    lua,
                    &this.executor,
                    &this.owner,
                    mlua::Value::Table(fields),
                    0,
                )?
                else {
                    return Err(mlua::Error::external(
                        "record fields must be a string map",
                    ));
                };
                value::to_lua(lua, Value::Record { type_name, fields }, this, 0)
            },
        );
        methods.add_method(
            "variant",
            |lua, this, (type_name, case, payload): (String, String, mlua::Value)| {
                let payload = value::from_lua(lua, &this.executor, &this.owner, payload, 0)?;
                value::to_lua(
                    lua,
                    Value::Variant {
                        type_name,
                        case,
                        value: Box::new(payload),
                    },
                    this,
                    0,
                )
            },
        );
        methods.add_method(
            "integer",
            |lua, this, (text, signed): (String, bool)| {
                let value = if signed {
                    Value::Integer(text.parse().map_err(mlua::Error::external)?)
                } else {
                    Value::Unsigned(
                        text.parse().map_err(mlua::Error::external)?,
                    )
                };
                value::to_lua(lua, value, this, 0)
            },
        );
        methods.add_method(
            "describe_object",
            |lua, this, object: mlua::AnyUserData| {
                let description = object
                    .borrow::<object::Proxy>()?
                    .object
                    .contract()
                    .clone()
                    .into_value()
                    .map_err(mlua::Error::external)?;
                value::to_lua(lua, description, this, 0)
            },
        );
        methods.add_method("describe", |lua, this, name: String| {
            let description = this
                .context
                .describe(&name)
                .and_then(ComponentValue::into_value)
                .map_err(mlua::Error::external)?;
            value::to_lua(lua, description, this, 0)
        });
        methods.add_async_method(
            "require",
            |lua, this, name: String| async move {
                let object = this
                    .context
                    .require_object(&name)
                    .await
                    .map_err(mlua::Error::external)?;
                value::to_lua(&lua, Value::Object(object), &this, 0)
            },
        );
        methods.add_async_method(
            "optional",
            |lua, this, name: String| async move {
                let object = this
                    .context
                    .require_optional_object(&name)
                    .await
                    .map_err(mlua::Error::external)?;
                match object {
                    Some(object) => {
                        value::to_lua(&lua, Value::Object(object), &this, 0)
                    }
                    None => Ok(mlua::Value::Nil),
                }
            },
        );
        methods.add_method("capability", |lua, this, name: String| {
            let object = this
                .context
                .interfaces()
                .capability(&name)
                .map_err(mlua::Error::external)?;
            value::to_lua(lua, Value::Object(object), this, 0)
        });
        methods.add_async_method(
            "provide_object",
            |_, this, object: mlua::AnyUserData| async move {
                let object = object.borrow::<object::Proxy>()?.object.clone();
                this.context
                    .provide_object(&this.executor, object)
                    .await
                    .map_err(mlua::Error::external)
            },
        );
        methods.add_method(
            "object",
            |lua, this, (description, handlers): (mlua::Value, mlua::Table)| {
                let description = value::from_lua(
                    lua,
                    &this.executor,
                    &this.owner,
                    description,
                    0,
                )?;
                let contract: composition_compat::Contract =
                    ComponentValue::from_value(description)
                        .map_err(mlua::Error::external)?;
                contract.validate().map_err(mlua::Error::external)?;
                let mut endpoints = std::collections::BTreeMap::new();
                for name in contract.methods.keys() {
                    let function: Function = handlers.raw_get(name.as_str())?;
                    endpoints.insert(
                        name.clone(),
                        value::function_endpoint(
                            lua,
                            &this.executor,
                            this.owner.clone(),
                            function,
                        )
                        .map_err(mlua::Error::external)?,
                    );
                }
                let object = composition_compat::Object::export(
                    &this.executor,
                    this.owner.clone(),
                    contract,
                    move |ctx, name, args| {
                        let endpoint = endpoints[&name].clone();
                        Box::pin(async move {
                            let output =
                                ctx.invoke(endpoint, Value::List(args)).await?;
                            Ok(Effect::read(output))
                        })
                    },
                )
                .map_err(mlua::Error::external)?;
                value::to_lua(lua, Value::Object(object), this, 0)
            },
        );
        methods.add_async_method(
            "call",
            |lua, this, (interface, arg): (String, mlua::Value)| async move {
                let arg =
                    value::from_lua(&lua, &this.executor, &this.owner, arg, 0)?;
                let result = this
                    .context
                    .call(&interface, arg)
                    .await
                    .map_err(mlua::Error::external)?;
                value::to_lua(&lua, result, &this, 0)
            },
        );
        methods.add_async_method(
            "provide",
            |lua, this, (interface, function): (String, Function)| async move {
                let endpoint = value::function_endpoint(
                    &lua,
                    &this.executor,
                    this.owner.clone(),
                    function,
                )
                .map_err(mlua::Error::external)?;
                this.context
                    .provide(&interface, endpoint)
                    .await
                    .map_err(mlua::Error::external)
            },
        );
        methods.add_async_method(
            "invoke",
            |lua, this, (handle, arg): (mlua::AnyUserData, mlua::Value)| async move {
                let endpoint = handle.borrow::<value::Handle>()?.0.clone();
                let arg = value::from_lua(&lua, &this.executor, &this.owner, arg, 0)?;
                let result = this
                    .context
                    .invoke(endpoint, arg)
                    .await
                    .map_err(mlua::Error::external)?;
                value::to_lua(&lua, result, &this, 0)
            },
        );
        methods.add_method("epoch", |_, this, ()| {
            Ok(this.context.identity().epoch)
        });
    }
}
pub(crate) fn script(error: mlua::Error) -> Error {
    // 剥离 Lua 回调包装但保留宿主 Error 类型，避免 Closed 等退化成 Script
    match &error {
        mlua::Error::ExternalError(inner) => inner
            .downcast_ref::<Error>()
            .cloned()
            .unwrap_or_else(|| Error::Script(error.to_string())),
        mlua::Error::CallbackError { cause, .. } => script((**cause).clone()),
        _ => Error::Script(error.to_string()),
    }
}
