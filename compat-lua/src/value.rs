use crate::{LuaContext, script};
use composition_compat::{Effect, Endpoint, Error, LocalExecutor, Result, Value};
use mlua::{Function, Lua, UserData};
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
const MAX_DEPTH: usize = 64;
const MAX_EXACT_INTEGER: i64 = 9_007_199_254_740_991;

pub(crate) fn function_endpoint(
    lua: &Lua,
    executor: &LocalExecutor,
    owner: composition_compat::GuestContext,
    function: Function,
) -> Result<Endpoint> {
    let lua = lua.clone();
    let local = executor.clone();
    executor.endpoint(move |context, value| {
        let lua = lua.clone();
        let executor = local.clone();
        let function = function.clone();
        let owner = owner.clone();
        Box::pin(async move {
            let _lease = owner.pin_installed().await?;
            let arg = to_lua(&lua, value, 0).map_err(script)?;
            let output_owner = owner.clone();
            let (output, inverse): (mlua::Value, Option<Function>) = function
                .call_async((
                    arg,
                    LuaContext {
                        context,
                        executor: executor.clone(),
                    },
                ))
                .await
                .map_err(script)?;
            // Preserve undo even if conversion of the operation output fails.
            let output = from_lua(&lua, &executor, &output_owner, output, 0).map_err(script);
            let undo = inverse.map(|inverse| -> composition_compat::LocalUndo {
                Box::new(move |context| {
                    Box::pin(async move {
                        inverse
                            .call_async::<()>(LuaContext { context, executor })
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
        mlua::Value::Table(table) => {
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
                Value::Map(map)
            }
        }
        _ => return Err(mlua::Error::external("unsupported cross-language value")),
    })
}

pub(crate) fn to_lua(lua: &Lua, value: Value, depth: usize) -> mlua::Result<mlua::Value> {
    if depth > MAX_DEPTH {
        return Err(mlua::Error::external("value depth exceeded"));
    }
    Ok(match value {
        Value::Null => mlua::Value::UserData(lua.create_userdata(Null)?),
        Value::Bool(v) => mlua::Value::Boolean(v),
        Value::Integer(v) => {
            if !(-MAX_EXACT_INTEGER..=MAX_EXACT_INTEGER).contains(&v) {
                return Err(mlua::Error::external(Error::ValueType(
                    "LuaJIT exact integer range",
                )));
            }
            // LuaJIT's public numeric ABI uses doubles for this value range.
            mlua::Value::Number(v as f64)
        }
        Value::Float(v) if v.is_finite() => mlua::Value::Number(v),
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
                table.raw_set(i + 1, to_lua(lua, item, depth + 1)?)?;
            }
            mlua::Value::Table(table)
        }
        Value::Map(v) => {
            let table = lua.create_table()?;
            for (key, item) in v {
                table.raw_set(key, to_lua(lua, item, depth + 1)?)?;
            }
            mlua::Value::Table(table)
        }
    })
}
