//! Embedded LuaJIT backend. Lua objects never implement Send and remain on the
//! LocalSet owner thread. This backend executes trusted code, not a sandbox.
mod value;
use composition_compat::{
    Backend, Definition, Effect, Endpoint, Error, GuestContext, LocalExecutor, Result, Value,
};
use mlua::{Function, Lua, UserData, UserDataMethods};
use std::rc::Rc;

#[derive(Default)]
pub struct LuaJit;
impl Backend for LuaJit {
    fn load(&self, executor: &LocalExecutor, definition: &Definition) -> Result<Endpoint> {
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
