use crate::{LuaContext, script};
use composition_compat::{Effect, Endpoint, LocalExecutor, Result, Value};
use mlua::{Function, Lua, MetaMethod, UserData, UserDataMethods};
use std::collections::BTreeMap;

#[derive(Clone)]
pub(crate) struct Handle(pub Endpoint);
impl UserData for Handle {}
#[derive(Clone)]
struct Bytes(Vec<u8>);
impl UserData for Bytes {}
#[derive(Clone)]
struct Null;
impl UserData for Null {}
#[derive(Clone)]
struct ExactInteger(Value);
impl UserData for ExactInteger {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_meta_method(MetaMethod::ToString, |_, this, ()| {
            Ok(match this.0 {
                Value::Integer(v) => v.to_string(),
                Value::Unsigned(v) => v.to_string(),
                _ => unreachable!(),
            })
        });
    }
}
const MAX_DEPTH: usize = 64;
const MAX_EXACT_INTEGER: i64 = 9_007_199_254_740_991;
tokio::task_local! {static ACTIVE_CALL:LuaContext;}
pub(crate) fn active_bridge(fallback: &LuaContext) -> LuaContext {
    ACTIVE_CALL
        .try_with(Clone::clone)
        .unwrap_or_else(|_| fallback.clone())
}
pub(crate) async fn in_call<T>(
    bridge: LuaContext,
    future: impl std::future::Future<Output = T>,
) -> T {
    ACTIVE_CALL.scope(bridge, future).await
}

pub(crate) fn function_endpoint(
    lua: &Lua,
    executor: &LocalExecutor,
    owner: composition_compat::GuestContext,
    function: Function,
) -> Result<Endpoint> {
    let lua = lua.clone();
    let local = executor.clone();
    executor.endpoint(move |context, value| {
        let context = context.with_interfaces(owner.interfaces());
        let lua = lua.clone();
        let executor = local.clone();
        let function = function.clone();
        let owner = owner.clone();
        Box::pin(async move {
            let _lease = owner.pin_installed().await?;
            let bridge = LuaContext {
                owner: owner.clone(),
                context: context.clone(),
                executor: executor.clone(),
            };
            let arg = to_lua(&lua, value, &bridge, 0).map_err(script)?;
            let output_owner = owner.clone();
            let (output, inverse): (mlua::Value, Option<Function>) = ACTIVE_CALL
                .scope(
                    bridge,
                    function.call_async((
                        arg,
                        LuaContext {
                            owner: owner.clone(),
                            context,
                            executor: executor.clone(),
                        },
                    )),
                )
                .await
                .map_err(script)?;
            // Preserve undo even if conversion of the operation output fails.
            let output = from_lua(&lua, &executor, &output_owner, output, 0).map_err(script);
            let undo = inverse.map(|inverse| -> composition_compat::LocalUndo {
                Box::new(move |context| {
                    let context = context.with_interfaces(owner.interfaces());
                    Box::pin(async move {
                        let bridge = LuaContext {
                            owner,
                            context,
                            executor,
                        };
                        in_call(bridge.clone(), inverse.call_async::<()>(bridge))
                            .await
                            .map_err(script)
                    })
                })
            });
            Ok(Effect {
                value: output,
                undo,
            })
        })
    })
}

pub(crate) fn from_lua(
    lua: &Lua,
    executor: &LocalExecutor,
    owner: &composition_compat::GuestContext,
    value: mlua::Value,
    depth: usize,
) -> mlua::Result<Value> {
    if depth > MAX_DEPTH {
        return Err(mlua::Error::external(
            "value depth exceeded or cyclic table",
        ));
    }
    Ok(match value {
        mlua::Value::Nil => Value::Null,
        mlua::Value::Boolean(v) => Value::Bool(v),
        mlua::Value::Integer(v) => Value::Integer(v),
        mlua::Value::Number(v) if v.is_finite() => Value::Float(v),
        mlua::Value::String(v) => match v.to_str() {
            Ok(text) => Value::String(text.to_string()),
            Err(_) => Value::Bytes(v.as_bytes().to_vec()),
        },
        mlua::Value::Function(v) => Value::Handle(
            function_endpoint(lua, executor, owner.clone(), v).map_err(mlua::Error::external)?,
        ),
        mlua::Value::UserData(v) if v.is::<Handle>() => {
            Value::Handle(v.borrow::<Handle>()?.0.clone())
        }
        mlua::Value::UserData(v) if v.is::<Bytes>() => Value::Bytes(v.borrow::<Bytes>()?.0.clone()),
        mlua::Value::UserData(v) if v.is::<Null>() => Value::Null,
        mlua::Value::UserData(v) if v.is::<ExactInteger>() => v.borrow::<ExactInteger>()?.0.clone(),
        mlua::Value::UserData(v) if v.is::<crate::object::Proxy>() => {
            Value::Object(v.borrow::<crate::object::Proxy>()?.object.clone())
        }
        mlua::Value::Table(table) => {
            if let Some(meta) = table.metatable() {
                if let Some(name) = meta.raw_get::<Option<String>>("__composition_record")? {
                    let mut fields = BTreeMap::new();
                    for entry in table.pairs::<String, mlua::Value>() {
                        let (k, v) = entry?;
                        fields.insert(k, from_lua(lua, executor, owner, v, depth + 1)?);
                    }
                    return Ok(Value::Record {
                        type_name: name,
                        fields: fields.into(),
                    });
                }
                if let Some(name) = meta.raw_get::<Option<String>>("__composition_variant")? {
                    return Ok(Value::Variant {
                        type_name: name,
                        case: table.raw_get("case")?,
                        value: Box::new(from_lua(
                            lua,
                            executor,
                            owner,
                            table.raw_get("value")?,
                            depth + 1,
                        )?),
                    });
                }
            }
            let len = table.raw_len();
            let pairs = table
                .pairs::<mlua::Value, mlua::Value>()
                .collect::<mlua::Result<Vec<_>>>()?;
            let list_tag = table
                .metatable()
                .map(|m| m.raw_get::<bool>("__composition_list"))
                .transpose()?
                .unwrap_or(false);
            if len > 0 || list_tag {
                if pairs.len() != len {
                    return Err(mlua::Error::external("mixed or sparse list"));
                }
                let mut list = Vec::with_capacity(len);
                for i in 1..=len {
                    let item: mlua::Value = table.raw_get(i)?;
                    if item == mlua::Value::Nil {
                        return Err(mlua::Error::external("sparse list"));
                    }
                    list.push(from_lua(lua, executor, owner, item, depth + 1)?);
                }
                Value::List(list)
            } else {
                let mut map = BTreeMap::new();
                for (key, item) in pairs {
                    let mlua::Value::String(key) = key else {
                        return Err(mlua::Error::external("map keys must be strings"));
                    };
                    map.insert(
                        key.to_str()?.to_string(),
                        from_lua(lua, executor, owner, item, depth + 1)?,
                    );
                }
                Value::Map(map.into())
            }
        }
        _ => return Err(mlua::Error::external("unsupported cross-language value")),
    })
}

pub(crate) fn to_lua(
    lua: &Lua,
    value: Value,
    bridge: &LuaContext,
    depth: usize,
) -> mlua::Result<mlua::Value> {
    if depth > MAX_DEPTH {
        return Err(mlua::Error::external("value depth exceeded"));
    }
    Ok(match value {
        Value::Null => mlua::Value::UserData(lua.create_userdata(Null)?),
        Value::Bool(v) => mlua::Value::Boolean(v),
        Value::Integer(v) => {
            if !(-MAX_EXACT_INTEGER..=MAX_EXACT_INTEGER).contains(&v) {
                return Ok(mlua::Value::UserData(
                    lua.create_userdata(ExactInteger(Value::Integer(v)))?,
                ));
            }
            // LuaJIT's public numeric ABI uses doubles for this value range.
            mlua::Value::Number(v as f64)
        }
        Value::Float(v) if v.is_finite() => mlua::Value::Number(v),
        Value::Unsigned(v) => {
            mlua::Value::UserData(lua.create_userdata(ExactInteger(Value::Unsigned(v)))?)
        }
        Value::Object(object) => {
            mlua::Value::UserData(lua.create_userdata(crate::object::Proxy {
                object,
                bridge: bridge.clone(),
            })?)
        }
        Value::Record { type_name, fields } => {
            let mlua::Value::Table(table) = to_lua(lua, Value::Map(fields), bridge, depth + 1)?
            else {
                unreachable!()
            };
            let tag = lua.create_table()?;
            tag.raw_set("__composition_record", type_name)?;
            table.set_metatable(Some(tag))?;
            mlua::Value::Table(table)
        }
        Value::Variant {
            type_name,
            case,
            value,
        } => {
            let table = lua.create_table()?;
            table.raw_set("case", case)?;
            table.raw_set("value", to_lua(lua, *value, bridge, depth + 1)?)?;
            let tag = lua.create_table()?;
            tag.raw_set("__composition_variant", type_name)?;
            table.set_metatable(Some(tag))?;
            mlua::Value::Table(table)
        }
        Value::Float(_) => return Err(mlua::Error::external("non-finite float")),
        Value::String(v) => mlua::Value::String(lua.create_string(v)?),
        Value::Bytes(v) => mlua::Value::UserData(lua.create_userdata(Bytes(v))?),
        Value::Handle(v) => mlua::Value::UserData(lua.create_userdata(Handle(v))?),
        Value::List(v) => {
            let table = lua.create_table()?;
            let tag = lua.create_table()?;
            tag.raw_set("__composition_list", true)?;
            table.set_metatable(Some(tag))?;
            for (i, item) in v.into_iter().enumerate() {
                table.raw_set(i + 1, to_lua(lua, item, bridge, depth + 1)?)?;
            }
            mlua::Value::Table(table)
        }
        Value::Map(v) => {
            let table = lua.create_table()?;
            for (key, item) in v {
                table.raw_set(key, to_lua(lua, item, bridge, depth + 1)?)?;
            }
            mlua::Value::Table(table)
        }
    })
}
