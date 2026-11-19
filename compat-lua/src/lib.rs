//! Embedded LuaJIT backend. Lua objects never implement Send and remain on the
//! LocalSet owner thread. This backend executes trusted code, not a sandbox.
mod object;
pub mod portable;
mod value;
use composition_compat::{
    Backend, Definition, Effect, Endpoint, Error, GuestContext, LocalExecutor, Result, Value,
};
use mlua::{Function, Lua, UserData, UserDataMethods};
use std::rc::Rc;

/// Cooperative instruction/wall-clock limits for trusted guest execution.
/// JIT compilation is disabled for bounded guests so count hooks are observed.
pub struct BoundedLuaJit {
    pub instruction_limit: u64,
    pub timeout: std::time::Duration,
}
impl Backend for BoundedLuaJit {
    fn load(&self, executor: &LocalExecutor, definition: &Definition) -> Result<Endpoint> {
        load(
            executor,
            definition,
            Some((self.instruction_limit, self.timeout)),
        )
    }
}

#[derive(Default)]
pub struct LuaJit;
impl Backend for LuaJit {
    fn load(&self, executor: &LocalExecutor, definition: &Definition) -> Result<Endpoint> {
        load(executor, definition, None)
    }
}
fn load(
    executor: &LocalExecutor,
    definition: &Definition,
    budget: Option<(u64, std::time::Duration)>,
) -> Result<Endpoint> {
    // Compile without executing top-level guest code during registration.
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
        Box::pin(async move {
            let lua = Lua::new();
            lua.set_app_data(ExecutionBudget(budget));
            if let Some((instructions, timeout)) = budget {
                lua.load("jit.off(); jit.flush()").exec().map_err(script)?;
                lua.set_memory_limit(16 * 1024 * 1024).map_err(script)?;
                for name in [
                    "io", "os", "package", "require", "debug", "jit", "ffi", "dofile", "loadfile",
                    "getfenv", "setfenv",
                ] {
                    lua.globals().set(name, mlua::Value::Nil).map_err(script)?;
                }
                let count = std::rc::Rc::new(std::cell::Cell::new(0_u64));
                let deadline = std::time::Instant::now() + timeout;
                lua.set_global_hook(
                    mlua::HookTriggers::new().every_nth_instruction(1000),
                    move |_, _| {
                        count.set(count.get() + 1000);
                        if count.get() > instructions || std::time::Instant::now() > deadline {
                            return Err(mlua::Error::RuntimeError(
                                "Lua execution budget exceeded".into(),
                            ));
                        }
                        Ok(mlua::VmState::Continue)
                    },
                )
                .map_err(script)?;
            }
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
                        return Err(Error::Script("对象返回不能同时指定continuation".into()));
                    }
                    let output =
                        value::from_lua(&lua, &executor, &guest_owner, first, 0).map_err(script)?;
                    if !matches!(output, Value::Object(_)) {
                        return Err(Error::Script("激活返回的userdata必须是自描述Object".into()));
                    }
                    return Ok(Effect::read(output));
                }
                mlua::Value::Nil => None,
                mlua::Value::Function(function) => Some(function),
                _ => return Err(Error::Script("激活需返回逆操作函数或自描述Object".into())),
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
                            value::in_call(bridge.clone(), inverse.call_async::<()>(bridge))
                                .await
                                .map_err(script)
                        })
                    }),
                )),
            }
        })
    })
}

#[derive(Clone)]
pub(crate) struct LuaContext {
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
        methods.add_method("json_decode", |lua, this, input: String| {
            let value = composition_compat::json_decode(&input).map_err(mlua::Error::external)?;
            value::to_lua(lua, value, this, 0)
        });
        methods.add_method("json_encode", |lua, this, input: mlua::Value| {
            let value = value::from_lua(lua, &this.executor, &this.owner, input, 0)?;
            composition_compat::json_encode(value).map_err(mlua::Error::external)
        });
        methods.add_method("continue", |lua, this, function: Function| {
            let endpoint =
                value::function_endpoint(lua, &this.executor, this.owner.clone(), function)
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
        methods.add_method("view", |_, this, ()| Ok(LuaView(this.context.view())));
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
                Vec<String>,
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
                    inject,
                    provide,
                };
                let budget = lua.app_data_ref::<ExecutionBudget>().and_then(|b| b.0);
                let endpoint =
                    load(&this.executor, &definition, budget).map_err(mlua::Error::external)?;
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
        methods.add_async_method("retire", |_, this, child: mlua::AnyUserData| async move {
            let child = child.borrow::<Child>()?.0;
            this.context
                .retire_child(child)
                .await
                .map_err(mlua::Error::external)
        });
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
                    return Err(mlua::Error::external("record fields must be a string map"));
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
        methods.add_method("integer", |lua, this, (text, signed): (String, bool)| {
            let value = if signed {
                Value::Integer(text.parse().map_err(mlua::Error::external)?)
            } else {
                Value::Unsigned(text.parse().map_err(mlua::Error::external)?)
            };
            value::to_lua(lua, value, this, 0)
        });
        methods.add_method("describe_object", |_, _, object: mlua::AnyUserData| {
            serde_json::to_string(object.borrow::<object::Proxy>()?.object.contract())
                .map_err(mlua::Error::external)
        });
        methods.add_method("describe", |_, this, name: String| {
            serde_json::to_string(
                &this
                    .context
                    .describe(&name)
                    .map_err(mlua::Error::external)?,
            )
            .map_err(mlua::Error::external)
        });
        methods.add_async_method("require", |lua, this, name: String| async move {
            let object = this
                .context
                .require_object(&name)
                .await
                .map_err(mlua::Error::external)?;
            value::to_lua(&lua, Value::Object(object), &this, 0)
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
            |lua, this, (description, handlers): (String, mlua::Table)| {
                let contract: composition_compat::Contract =
                    serde_json::from_str(&description).map_err(mlua::Error::external)?;
                contract.validate().map_err(mlua::Error::external)?;
                let mut endpoints = std::collections::BTreeMap::new();
                for name in contract.methods.keys() {
                    let function: Function = handlers.raw_get(name.as_str())?;
                    endpoints.insert(
                        name.clone(),
                        value::function_endpoint(lua, &this.executor, this.owner.clone(), function)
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
                            let output = ctx.invoke(endpoint, Value::List(args)).await?;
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
                let arg = value::from_lua(&lua, &this.executor, &this.owner, arg, 0)?;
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
                let endpoint =
                    value::function_endpoint(&lua, &this.executor, this.owner.clone(), function)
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
        methods.add_method("epoch", |_, this, ()| Ok(this.context.identity().epoch));
    }
}
pub(crate) fn script(error: mlua::Error) -> Error {
    // Preserve typed host errors through Lua callback frames.
    match &error {
        mlua::Error::ExternalError(inner) => inner
            .downcast_ref::<Error>()
            .cloned()
            .unwrap_or_else(|| Error::Script(error.to_string())),
        mlua::Error::CallbackError { cause, .. } => script((**cause).clone()),
        _ => Error::Script(error.to_string()),
    }
}
