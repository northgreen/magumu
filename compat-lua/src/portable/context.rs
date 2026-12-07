//! 动态库内Lua上下文：把脚本操作转成宿主Kernel能力调用
//!
//! 重入回调在单VM的poll作用域切换当前调用通道；kernel能力仍来自原Bridge。
//! guest/import/released集合记录跨ABI对象引用，解释器回收与宿主租约释放需分别完成
use super::{error, values};
use composition_compat::ComponentValue;
use composition_native::{
    Capability, Wire,
    sdk::{Host, NativeEffect},
};
use mlua::{Function, Lua, UserData, UserDataMethods};
#[derive(Clone)]
/// 同一 VM 的代码 owner 能力及引用记账；host 随调用 poll 切换，kernel 不变
pub(super) struct Bridge {
    pub host: Host,
    pub kernel: Capability,
    pub guests:
        std::rc::Rc<std::cell::RefCell<std::collections::BTreeSet<u64>>>,
    pub imports:
        std::rc::Rc<std::cell::RefCell<std::collections::BTreeSet<u64>>>,
    pub released:
        std::rc::Rc<std::cell::RefCell<std::collections::BTreeSet<u64>>>,
    pub call: super::call_scope::CallScope<Host>,
}
impl Bridge {
    /// 取得当前 poll 的真实请求通道，不用消费者替换 owner 的 Kernel 目录
    pub fn active(&self) -> Self {
        self.with_host(self.call.current().unwrap_or_else(|| self.host.clone()))
    }
    /// 只替换请求通道，其余 VM 资源表、调用槽与 Kernel 委托身份保持共享
    pub fn with_host(&self, host: Host) -> Self {
        Self {
            host,
            kernel: self.kernel.clone(),
            guests: self.guests.clone(),
            imports: self.imports.clone(),
            released: self.released.clone(),
            call: self.call.clone(),
        }
    }
    async fn call(&self, method: &str, args: Vec<Wire>) -> mlua::Result<Wire> {
        self.active()
            .host
            .call(self.kernel.id, method, args)
            .await
            .map_err(mlua::Error::external)
    }
    /// GC 后释放临时导入能力，但保留输出内引用的 ID，直到宿主完成解码
    ///
    /// 取走待释放集合后再 await，避免 RefCell 借用跨宿主重入；释放失败传播
    pub async fn collect(
        &self,
        lua: &Lua,
        output: Option<&Wire>,
    ) -> Result<(), String> {
        let mut keep = std::collections::BTreeSet::new();
        if let Some(value) = output {
            values::host_ids(value, &mut keep);
        }
        lua.gc_collect().map_err(error)?;
        let released = std::mem::take(&mut *self.released.borrow_mut());
        for id in released {
            if keep.contains(&id) {
                self.released.borrow_mut().insert(id);
                continue;
            }
            if self.imports.borrow_mut().remove(&id) {
                self.active().host.release(id).await?;
            }
        }
        Ok(())
    }
}
impl UserData for Bridge {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("json_decode", |lua, this, input: String| {
            let value = composition_compat::json_decode(&input)
                .map_err(mlua::Error::external)?;
            values::to_lua(
                lua,
                this,
                values::data_to_wire(value).map_err(mlua::Error::external)?,
                0,
            )
        });
        methods.add_method("json_encode", |lua, this, input: mlua::Value| {
            let value = values::from_lua(lua, this, input, 0)?;
            composition_compat::json_encode(
                values::wire_to_data(value).map_err(mlua::Error::external)?,
            )
            .map_err(mlua::Error::external)
        });
        methods.add_method(
            "integer",
            |lua, this, (text, signed): (String, bool)| {
                let value = if signed {
                    Wire::Integer(text.parse().map_err(mlua::Error::external)?)
                } else {
                    Wire::Unsigned(text.parse().map_err(mlua::Error::external)?)
                };
                values::to_lua(lua, this, value, 0)
            },
        );
        methods.add_method(
            "record",
            |lua, this, (type_name, fields): (String, mlua::Table)| {
                let Wire::Map(fields) =
                    values::from_lua(lua, this, mlua::Value::Table(fields), 0)?
                else {
                    return Err(mlua::Error::external("record需要字符串字段"));
                };
                values::to_lua(lua, this, Wire::Record { type_name, fields }, 0)
            },
        );
        methods.add_method(
            "variant",
            |lua, this, (type_name, case, payload): (String, String, mlua::Value)| {
                let value = values::from_lua(lua, this, payload, 0)?;
                values::to_lua(
                    lua,
                    this,
                    Wire::Variant {
                        type_name,
                        case,
                        value: Box::new(value),
                    },
                    0,
                )
            },
        );
        methods.add_method(
            "describe_object",
            |lua, this, object: mlua::AnyUserData| {
                let proxy = object.borrow::<values::Proxy>()?;
                let contract = proxy
                    .capability
                    .contract
                    .clone()
                    .ok_or_else(|| mlua::Error::external("对象缺少契约"))?;
                let value =
                    contract.into_value().map_err(mlua::Error::external)?;
                let wire = values::data_to_wire(value)
                    .map_err(mlua::Error::external)?;
                values::to_lua(lua, this, wire, 0)
            },
        );
        methods.add_method("continue", |lua, this, function: Function| {
            let value = values::callback(lua, this, function)
                .map_err(mlua::Error::external)?;
            values::to_lua(
                lua,
                this,
                Wire::Variant {
                    type_name: "composition.activation".into(),
                    case: "continue".into(),
                    value: Box::new(value),
                },
                0,
            )
        });
        methods.add_async_method(
            "describe",
            |lua, this, name: String| async move {
                let value =
                    this.call("describe", vec![Wire::String(name)]).await?;
                values::to_lua(&lua, &this, value, 0)
            },
        );
        methods.add_async_method("epoch", |_, this, ()| async move {
            let Wire::Unsigned(epoch) = this.call("epoch", vec![]).await?
            else {
                return Err(mlua::Error::external("代次类型错误"));
            };
            Ok(epoch)
        });
        methods.add_async_method(
            "require",
            |lua, this, name: String| async move {
                let value =
                    this.call("require", vec![Wire::String(name)]).await?;
                values::to_lua(&lua, &this, value, 0)
            },
        );
        methods.add_async_method(
            "capability",
            |lua, this, name: String| async move {
                let value =
                    this.call("capability", vec![Wire::String(name)]).await?;
                values::to_lua(&lua, &this, value, 0)
            },
        );
        methods.add_async_method(
            "optional",
            |lua, this, name: String| async move {
                let value =
                    this.call("get_optional", vec![Wire::String(name)]).await?;
                match value {
                    Wire::Null => Ok(mlua::Value::Nil),
                    value @ (Wire::Host(_) | Wire::Guest(_)) => {
                        values::to_lua(&lua, &this, value, 0)
                    }
                    _ => Err(mlua::Error::external("optional响应类型错误")),
                }
            },
        );
        methods.add_async_method(
            "call",
            |lua, this, (name, value): (String, mlua::Value)| async move {
                let value = values::from_lua(&lua, &this, value, 0)?;
                let value =
                    this.call("call", vec![Wire::String(name), value]).await?;
                values::to_lua(&lua, &this, value, 0)
            },
        );
        methods.add_async_method(
            "provide",
            |lua, this, (name, function): (String, Function)| async move {
                let function = values::callback(&lua, &this, function)
                    .map_err(mlua::Error::external)?;
                this.call("provide", vec![Wire::String(name), function])
                    .await?;
                Ok(())
            },
        );
        methods.add_async_method(
            "provide_object",
            |_, this, object: mlua::AnyUserData| async move {
                let object = object.borrow::<values::Proxy>()?.clone();
                let name = object
                    .capability
                    .contract
                    .as_ref()
                    .ok_or_else(|| mlua::Error::external("对象缺少契约"))?
                    .interface
                    .key();
                let value = if object.guest {
                    Wire::Guest(object.capability)
                } else {
                    Wire::Host(object.capability)
                };
                let callback = this
                    .host
                    .callback(move |_, _| {
                        let value = value.clone();
                        Box::pin(async move { Ok(NativeEffect::read(value)) })
                    })
                    .map_err(mlua::Error::external)?;
                this.call("provide", vec![Wire::String(name), callback])
                    .await?;
                Ok(())
            },
        );
        methods.add_async_method(
            "invoke",
            |lua, this, (handle, value): (mlua::AnyUserData, mlua::Value)| async move {
                let handle = values::from_lua(&lua, &this, mlua::Value::UserData(handle), 0)?;
                let value = values::from_lua(&lua, &this, value, 0)?;
                let value = this.call("invoke", vec![handle, value]).await?;
                values::to_lua(&lua, &this, value, 0)
            },
        );
        methods.add_async_method("kernel", |lua, this, ()| async move {
            values::to_lua(&lua, &this, Wire::Host(this.kernel.clone()), 0)
        });
        methods.add_async_method("view", |lua, this, ()| async move {
            let value = this.call("view", vec![]).await?;
            values::to_lua(&lua, &this, value, 0)
        });
        methods.add_async_method(
            "isolate",
            |lua, this, (view, name): (mlua::AnyUserData, String)| async move {
                let proxy = view.borrow::<values::Proxy>()?.clone();
                let value = this
                    .active()
                    .host
                    .call(
                        proxy.capability.id,
                        "isolate",
                        vec![Wire::String(name)],
                    )
                    .await
                    .map_err(mlua::Error::external)?;
                values::to_lua(&lua, &this, value, 0)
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
                let value = if let Some(view) = view {
                    values::from_lua(
                        &lua,
                        &this,
                        mlua::Value::UserData(view),
                        0,
                    )?
                } else {
                    this.call("view", vec![]).await?
                };
                let Wire::Host(view) = value else {
                    return Err(mlua::Error::external("无效View"));
                };
                let definition = composition_compat::Definition {
                    name,
                    source,
                    inject: crate::requirements::parse(inject)?,
                    provide,
                    backend: "lua".into(),
                };
                let value = this
                    .active()
                    .host
                    .call(
                        view.id,
                        "spawn",
                        vec![
                            values::data_to_wire(
                                definition
                                    .into_value()
                                    .map_err(mlua::Error::external)?,
                            )
                            .map_err(mlua::Error::external)?,
                        ],
                    )
                    .await
                    .map_err(mlua::Error::external)?;
                values::to_lua(&lua, &this, value, 0)
            },
        );
        methods.add_async_method(
            "retire",
            |_, this, child: mlua::AnyUserData| async move {
                let proxy = child.borrow::<values::Proxy>()?.clone();
                this.active()
                    .host
                    .call(proxy.capability.id, "retire", vec![])
                    .await
                    .map_err(mlua::Error::external)?;
                Ok(())
            },
        );
        methods.add_method(
            "object",
            |lua, this, (description, handlers): (mlua::Value, mlua::Table)| {
                object(lua, this, description, handlers)
            },
        );
    }
}
/// 先验证全部方法及契约，再登记 Guest 对象；方法执行经宿主 Kernel 记账
fn object(
    lua: &Lua,
    bridge: &Bridge,
    description: mlua::Value,
    handlers: mlua::Table,
) -> mlua::Result<mlua::Value> {
    let description = values::from_lua(lua, bridge, description, 0)?;
    let description =
        values::wire_to_data(description).map_err(mlua::Error::external)?;
    let contract = composition_compat::Contract::from_value(description)
        .map_err(mlua::Error::external)?;
    contract.validate().map_err(mlua::Error::external)?;
    let mut methods = std::collections::BTreeMap::new();
    for name in contract.methods.keys() {
        let function: Function = handlers.raw_get(name.as_str())?;
        methods.insert(name.clone(), function);
    }
    let (lua_owned, owner) = (lua.clone(), bridge.clone());
    let object = bridge
        .host
        .object(contract, move |host, name, args| {
            let (lua, bridge, function) = (
                lua_owned.clone(),
                owner.with_host(host),
                methods.get(&name).cloned(),
            );
            Box::pin(invoke_method(lua, bridge, function, args))
        })
        .map_err(mlua::Error::external)?;
    if let Wire::Guest(cap) = &object {
        bridge.guests.borrow_mut().insert(cap.id);
    }
    values::to_lua(lua, bridge, object, 0)
}

/// bridge保留代码owner目录，poll作用域只切换本次宿主回调通道；转换失败仍交回inverse。
async fn invoke_method(
    lua: Lua,
    bridge: Bridge,
    function: Option<Function>,
    args: Vec<Wire>,
) -> Result<NativeEffect, String> {
    let function = function.ok_or("未知Lua方法")?;
    let input =
        values::to_lua(&lua, &bridge, Wire::List(args), 0).map_err(error)?;
    let (output, inverse): (mlua::Value, Option<Function>) = bridge
        .call
        .scope(
            bridge.host.clone(),
            function.call_async((input, bridge.clone())),
        )
        .await
        .map_err(error)?;
    let value = values::from_lua(&lua, &bridge, output, 0).map_err(error);
    let cleanup = bridge.collect(&lua, value.as_ref().ok()).await;
    let value = value.and_then(|value| cleanup.map(|_| value));
    Ok(NativeEffect {
        value,
        undo: inverse.map(|function| values::inverse(lua, bridge, function)),
    })
}
