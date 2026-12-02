//! 动态语言库的 Wire/Lua 转换与代理租约，不向宿主暴露 Lua 指针
//!
//! userdata 保存不能由 Lua 数值/nil 表达的值；Host 导入引用的最后观察者
//! 只登记待释放 ID，由 Bridge::collect 在可 await 的边界真正释放
use super::{Bridge, error};
use composition_native::{
    Capability, Wire,
    sdk::{Inverse, NativeEffect},
};
use mlua::{Function, Lua, MetaMethod, MultiValue, UserData, UserDataMethods};
use std::collections::BTreeMap;
#[derive(Clone)]
/// 精确整数、空值及字节等不应降格成 Lua 原生表示的拥有型值
pub(super) struct Stored(pub Wire);
impl UserData for Stored {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_meta_method(MetaMethod::ToString, |_, this, ()| {
            Ok(match &this.0 {
                Wire::Integer(v) => v.to_string(),
                Wire::Unsigned(v) => v.to_string(),
                _ => "typed value".into(),
            })
        });
    }
}
#[derive(Clone)]
/// 自描述能力代理，guest 标识方向；不能仅比较数字 ID 判断跨方向身份
pub(super) struct Proxy {
    pub capability: Capability,
    pub guest: bool,
    pub bridge: Bridge,
    _lease: std::rc::Rc<ImportLease>,
}
struct ImportLease {
    bridge: Bridge,
    target: u64,
    guest: bool,
}
impl Drop for ImportLease {
    fn drop(&mut self) {
        // Drop 不能 await；只登记普通 Host 能力，Kernel 由 VM 总清理统一释放
        if !self.guest && self.target != self.bridge.kernel.id {
            self.bridge.released.borrow_mut().insert(self.target);
        }
    }
}
impl UserData for Proxy {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_meta_method(
            MetaMethod::Index,
            |lua, this, name: String| {
                if !this.capability.contract.as_ref().is_some_and(|contract| {
                    contract.methods.contains_key(&name)
                }) {
                    return Err(mlua::Error::external(format!(
                        "未知方法：{name}"
                    )));
                }
                let proxy = this.clone();
                lua.create_async_function(move |lua, mut args: MultiValue| {
                    let (proxy, name) = (proxy.clone(), name.clone());
                    async move {
                        if let Some(mlua::Value::UserData(first)) = args.front()
                            && let Ok(value) = first.borrow::<Proxy>()
                            && value.capability.id == proxy.capability.id
                            && value.guest == proxy.guest
                        {
                            args.pop_front();
                        }
                        let bridge = proxy.bridge.active();
                        let args = args
                            .into_iter()
                            .map(|v| from_lua(&lua, &bridge, v, 0))
                            .collect::<mlua::Result<Vec<_>>>()?;
                        let value = if proxy.guest {
                            // 模块内对象也必须经 Kernel.invoke_object，不能直接调 Lua
                            // 处理器跳过内核的副作用登记和逆操作顺序
                            bridge
                                .host
                                .call(
                                    bridge.kernel.id,
                                    "invoke_object",
                                    vec![
                                        Wire::Guest(proxy.capability.clone()),
                                        Wire::String(name),
                                        Wire::List(args),
                                    ],
                                )
                                .await
                                .map_err(mlua::Error::external)?
                        } else {
                            bridge
                                .host
                                .call(proxy.capability.id, name, args)
                                .await
                                .map_err(mlua::Error::external)?
                        };
                        to_lua(&lua, &bridge, value, 0)
                    }
                })
            },
        );
    }
}
/// 发布回调并记录 Guest ID；输出/GC 失败仍保留脚本返回的逆操作
pub(super) fn callback(
    lua: &Lua,
    bridge: &Bridge,
    function: Function,
) -> Result<Wire, String> {
    let lua = lua.clone();
    let owner = bridge.clone();
    let value = bridge.host.callback(move |host, input| {
        let (lua, bridge, function) =
            (lua.clone(), owner.with_host(host), function.clone());
        Box::pin(async move {
            let arg = to_lua(&lua, &bridge, input, 0).map_err(error)?;
            let (output, inverse): (mlua::Value, Option<Function>) = bridge
                .call
                .scope(
                    bridge.host.clone(),
                    function.call_async((arg, bridge.clone())),
                )
                .await
                .map_err(error)?;
            let value = from_lua(&lua, &bridge, output, 0).map_err(error);
            let cleanup = bridge.collect(&lua, value.as_ref().ok()).await;
            let value = value.and_then(|value| cleanup.map(|_| value));
            Ok(NativeEffect {
                value,
                undo: inverse
                    .map(|function| self::inverse(lua, bridge, function)),
            })
        })
    })?;
    if let Wire::Guest(cap) = &value {
        bridge.guests.borrow_mut().insert(cap.id);
    }
    Ok(value)
}
/// 保活 VM 与 owner，清理时仅更换 Host 为清理请求通道，不复用激活请求
pub(super) fn inverse(lua: Lua, owner: Bridge, function: Function) -> Inverse {
    Box::new(move |host| {
        let bridge = owner.with_host(host);
        Box::pin(async move {
            let _lua = lua;
            let call = bridge.call.clone();
            call.scope(bridge.host.clone(), function.call_async::<()>(bridge))
                .await
                .map_err(error)?;
            Ok(Wire::Null)
        })
    })
}
/// 递归保留名义标签、能力方向及精确数值，拒绝稀疏/混合表和超过 64 层的值
pub(super) fn from_lua(
    lua: &Lua,
    bridge: &Bridge,
    value: mlua::Value,
    depth: usize,
) -> mlua::Result<Wire> {
    if depth > 64 {
        return Err(mlua::Error::external("值深度超过64"));
    }
    Ok(match value {
        mlua::Value::Nil => Wire::Null,
        mlua::Value::Boolean(v) => Wire::Bool(v),
        mlua::Value::Integer(v) => Wire::Integer(v),
        mlua::Value::Number(v) if v.is_finite() => Wire::Float(v),
        mlua::Value::String(v) => match v.to_str() {
            Ok(text) => Wire::String(text.to_string()),
            Err(_) => Wire::Bytes(v.as_bytes().to_vec()),
        },
        mlua::Value::UserData(value) => {
            if let Ok(value) = value.borrow::<Stored>() {
                value.0.clone()
            } else {
                let proxy = value.borrow::<Proxy>()?;
                if proxy.guest {
                    Wire::Guest(proxy.capability.clone())
                } else {
                    Wire::Host(proxy.capability.clone())
                }
            }
        }
        mlua::Value::Function(function) => {
            callback(lua, bridge, function).map_err(mlua::Error::external)?
        }
        mlua::Value::Table(table) => {
            if let Some(meta) = table.metatable() {
                if let Some(type_name) =
                    meta.raw_get::<Option<String>>("__composition_record")?
                {
                    let fields = table
                        .pairs::<String, mlua::Value>()
                        .map(|pair| {
                            let (k, v) = pair?;
                            Ok((k, from_lua(lua, bridge, v, depth + 1)?))
                        })
                        .collect::<mlua::Result<_>>()?;
                    return Ok(Wire::Record { type_name, fields });
                }
                if let Some(type_name) =
                    meta.raw_get::<Option<String>>("__composition_variant")?
                {
                    return Ok(Wire::Variant {
                        type_name,
                        case: table.raw_get("case")?,
                        value: Box::new(from_lua(
                            lua,
                            bridge,
                            table.raw_get("value")?,
                            depth + 1,
                        )?),
                    });
                }
            }
            let list_tag = table
                .metatable()
                .map(|meta| meta.raw_get::<bool>("__composition_list"))
                .transpose()?
                .unwrap_or(false);
            let mut integer = BTreeMap::new();
            let mut strings = BTreeMap::new();
            for pair in table.pairs::<mlua::Value, mlua::Value>() {
                let (k, v) = pair?;
                let v = from_lua(lua, bridge, v, depth + 1)?;
                match k {
                    mlua::Value::Integer(k) if k > 0 => {
                        integer.insert(k, v);
                    }
                    mlua::Value::String(k) => {
                        strings.insert(k.to_str()?.to_owned(), v);
                    }
                    _ => {
                        return Err(mlua::Error::external(
                            "表键必须是字符串或连续正整数",
                        ));
                    }
                }
            }
            if !integer.is_empty() || list_tag {
                if !strings.is_empty()
                    || integer.keys().copied().ne(1..=integer.len() as i64)
                {
                    return Err(mlua::Error::external("混合或稀疏表"));
                }
                Wire::List(integer.into_values().collect())
            } else {
                Wire::Map(strings)
            }
        }
        _ => return Err(mlua::Error::external("不支持的Lua值")),
    })
}
/// 递归构造脚本值；Host 能力登记导入观察者，Guest 能力仍归模块对象表
pub(super) fn to_lua(
    lua: &Lua,
    bridge: &Bridge,
    value: Wire,
    depth: usize,
) -> mlua::Result<mlua::Value> {
    if depth > 64 {
        return Err(mlua::Error::external("值深度超过64"));
    }
    Ok(match value {
        Wire::Null => {
            mlua::Value::UserData(lua.create_userdata(Stored(Wire::Null))?)
        }
        Wire::Bool(v) => mlua::Value::Boolean(v),
        Wire::Integer(v)
            if (-9_007_199_254_740_991..=9_007_199_254_740_991)
                .contains(&v) =>
        {
            mlua::Value::Integer(v)
        }
        Wire::Float(v) if v.is_finite() => mlua::Value::Number(v),
        Wire::String(v) => mlua::Value::String(lua.create_string(v)?),
        Wire::List(values) => {
            let table = lua.create_table()?;
            let meta = lua.create_table()?;
            meta.raw_set("__composition_list", true)?;
            table.set_metatable(Some(meta))?;
            for (index, value) in values.into_iter().enumerate() {
                table.raw_set(
                    index + 1,
                    to_lua(lua, bridge, value, depth + 1)?,
                )?;
            }
            mlua::Value::Table(table)
        }
        Wire::Map(values) => {
            let table = lua.create_table()?;
            for (key, value) in values {
                table.raw_set(key, to_lua(lua, bridge, value, depth + 1)?)?;
            }
            mlua::Value::Table(table)
        }
        Wire::Record { type_name, fields } => {
            let table = lua.create_table()?;
            for (k, v) in fields {
                table.raw_set(k, to_lua(lua, bridge, v, depth + 1)?)?;
            }
            let meta = lua.create_table()?;
            meta.raw_set("__composition_record", type_name)?;
            table.set_metatable(Some(meta))?;
            mlua::Value::Table(table)
        }
        Wire::Variant {
            type_name,
            case,
            value,
        } => {
            let table = lua.create_table()?;
            table.raw_set("case", case)?;
            table.raw_set("value", to_lua(lua, bridge, *value, depth + 1)?)?;
            let meta = lua.create_table()?;
            meta.raw_set("__composition_variant", type_name)?;
            table.set_metatable(Some(meta))?;
            mlua::Value::Table(table)
        }
        Wire::Host(capability) => {
            bridge.imports.borrow_mut().insert(capability.id);
            mlua::Value::UserData(lua.create_userdata(Proxy {
                _lease: std::rc::Rc::new(ImportLease {
                    bridge: bridge.clone(),
                    target: capability.id,
                    guest: false,
                }),
                capability,
                guest: false,
                bridge: bridge.clone(),
            })?)
        }
        Wire::Guest(capability) => {
            mlua::Value::UserData(lua.create_userdata(Proxy {
                _lease: std::rc::Rc::new(ImportLease {
                    bridge: bridge.clone(),
                    target: capability.id,
                    guest: true,
                }),
                capability,
                guest: true,
                bridge: bridge.clone(),
            })?)
        }
        value => mlua::Value::UserData(lua.create_userdata(Stored(value))?),
    })
}
/// 收集返回值树里的 Host ID，防止宿主尚未解码时被 GC 释放
pub(super) fn host_ids(
    value: &Wire,
    ids: &mut std::collections::BTreeSet<u64>,
) {
    match value {
        Wire::Host(cap) => {
            ids.insert(cap.id);
        }
        Wire::List(values) => {
            for value in values {
                host_ids(value, ids);
            }
        }
        Wire::Map(values) | Wire::Record { fields: values, .. } => {
            for value in values.values() {
                host_ids(value, ids);
            }
        }
        Wire::Variant { value, .. } => host_ids(value, ids),
        _ => {}
    }
}
/// JSON/反射仅转换纯数据，保留名义标签，遇到能力明确报错而不序列化数字 ID
pub(super) fn data_to_wire(
    value: composition_compat::Value,
) -> Result<Wire, String> {
    use composition_compat::Value as V;
    Ok(match value {
        V::Null => Wire::Null,
        V::Bool(v) => Wire::Bool(v),
        V::Integer(v) => Wire::Integer(v),
        V::Unsigned(v) => Wire::Unsigned(v),
        V::Float(v) => Wire::Float(v),
        V::String(v) => Wire::String(v),
        V::Bytes(v) => Wire::Bytes(v),
        V::List(v) => Wire::List(
            v.into_iter().map(data_to_wire).collect::<Result<_, _>>()?,
        ),
        V::Map(v) => Wire::Map(
            v.into_iter()
                .map(|(k, v)| Ok((k, data_to_wire(v)?)))
                .collect::<Result<_, String>>()?,
        ),
        V::Record { type_name, fields } => Wire::Record {
            type_name,
            fields: fields
                .into_iter()
                .map(|(k, v)| Ok((k, data_to_wire(v)?)))
                .collect::<Result<_, String>>()?,
        },
        V::Variant {
            type_name,
            case,
            value,
        } => Wire::Variant {
            type_name,
            case,
            value: Box::new(data_to_wire(*value)?),
        },
        _ => return Err("JSON不能包含能力句柄".into()),
    })
}
/// 纯数据反向转换；Host/Guest 能力不能通过 JSON 绕过委托边界
pub(super) fn wire_to_data(
    value: Wire,
) -> Result<composition_compat::Value, String> {
    use composition_compat::Value as V;
    Ok(match value {
        Wire::Null => V::Null,
        Wire::Bool(v) => V::Bool(v),
        Wire::Integer(v) => V::Integer(v),
        Wire::Unsigned(v) => V::Unsigned(v),
        Wire::Float(v) => V::Float(v),
        Wire::String(v) => V::String(v),
        Wire::Bytes(v) => V::Bytes(v),
        Wire::List(v) => {
            V::List(v.into_iter().map(wire_to_data).collect::<Result<_, _>>()?)
        }
        Wire::Map(v) => V::Map(
            v.into_iter()
                .map(|(k, v)| Ok((k, wire_to_data(v)?)))
                .collect::<Result<_, String>>()?,
        ),
        Wire::Record { type_name, fields } => V::Record {
            type_name,
            fields: fields
                .into_iter()
                .map(|(k, v)| Ok((k, wire_to_data(v)?)))
                .collect::<Result<_, String>>()?,
        },
        Wire::Variant {
            type_name,
            case,
            value,
        } => V::Variant {
            type_name,
            case,
            value: Box::new(wire_to_data(*value)?),
        },
        _ => return Err("JSON不能包含能力句柄".into()),
    })
}
