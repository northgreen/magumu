//! Embedded LuaJIT backend. Lua objects never implement Send and remain on the
//! LocalSet owner thread. This backend executes trusted code, not a sandbox.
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
                context,
                executor: executor.clone(),
            };
            let inverse: Option<Function> = activate.call_async(guest).await.map_err(script)?;
            match inverse {
                None => Ok(Effect::read(Value::Null)),
                Some(inverse) => Ok(Effect::new(
                    Value::Null,
                    Box::new(move |context| {
                        Box::pin(async move {
                            inverse
                                .call_async::<()>(LuaContext { context, executor })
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
    pub executor: LocalExecutor,
}
impl UserData for LuaContext {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_async_method(
            "call",
            |lua, this, (interface, arg): (String, mlua::Value)| async move {
                let arg = value::from_lua(&lua, &this.executor, &this.context, arg, 0)?;
                let result = this
                    .context
                    .call(&interface, arg)
                    .await
                    .map_err(mlua::Error::external)?;
                value::to_lua(&lua, result, 0)
            },
        );
        methods.add_async_method(
            "provide",
            |lua, this, (interface, function): (String, Function)| async move {
                let endpoint =
                    value::function_endpoint(&lua, &this.executor, this.context.clone(), function)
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
                let arg = value::from_lua(&lua, &this.executor, &this.context, arg, 0)?;
                let result = this
                    .context
                    .invoke(endpoint, arg)
                    .await
                    .map_err(mlua::Error::external)?;
                value::to_lua(&lua, result, 0)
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
