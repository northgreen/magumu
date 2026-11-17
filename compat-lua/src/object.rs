//! 一次实现的通用对象代理，方法目录由运行时契约提供
use crate::{LuaContext, value};
use composition_compat::{Error, Object};
use mlua::{MetaMethod, MultiValue, UserData, UserDataMethods};

#[derive(Clone)]
pub(crate) struct Proxy {
    pub object: Object,
    pub bridge: LuaContext,
}
impl UserData for Proxy {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_meta_method(MetaMethod::Index, |lua, this, name: String| {
            if !this.object.contract().methods.contains_key(&name) {
                return Err(mlua::Error::external(Error::UnknownMethod(name)));
            }
            let object = this.object.clone();
            let bridge = this.bridge.clone();
            lua.create_async_function(move |lua, mut arguments: MultiValue| {
                let object = object.clone();
                let bridge = value::active_bridge(&bridge);
                let name = name.clone();
                async move {
                    // 冒号语法产生的 self 必须是同一个对象，不能吞掉真正的首参数
                    if let Some(mlua::Value::UserData(first)) = arguments.front()
                        && let Ok(proxy) = first.borrow::<Proxy>()
                        && proxy.object.identity() == object.identity()
                    {
                        arguments.pop_front();
                    }
                    let values = arguments
                        .into_iter()
                        .map(|arg| value::from_lua(&lua, &bridge.executor, &bridge.context, arg, 0))
                        .collect::<mlua::Result<Vec<_>>>()?;
                    let result = object
                        .invoke(&bridge.context, &name, values)
                        .await
                        .map_err(mlua::Error::external)?;
                    value::to_lua(&lua, result, &bridge, 0)
                }
            })
        });
    }
}
