# composition_compat_macros

为 Rust 组件生成语言无关的类型描述、值转换、对象分派与类型化客户端，通过 `composition_compat` 使用，无需直接依赖此包

```rust,ignore
use composition_compat::{ComponentValue, component_interface, Result};

#[derive(ComponentValue)]
pub struct Request { message: String }

struct Greeter;

#[component_interface(namespace = "demo", name = "greeter", version = 1)]
impl Greeter {
    pub async fn greet(&self, request: Request) -> Result<String> {
        Ok(format!("你好，{}", request.message))
    }
}
```

宏生成 `Greeter::contract()`、`Rc<Greeter>::export()` 和 `GreeterClient`。Lua 等语言通过通用对象代理使用同一描述，不需要 `LuaGreeter` 绑定

GuestContext参数由运行时注入，不成为公开参数。宏另生成portable_contract和dispatch_portable，供 [原生动态模块SDK](../compat-native/README.md) 自动导出普通数据方法；涉及宿主能力或逆操作的方法使用SDK的显式能力及回执协议

`native_interface` 为独立动态模块生成NativeExport，Host参数由SDK注入；Callback、对象和EffectValue同样自动转换及分派。与component_interface使用相同的ComponentValue数据定义，区别只在进程内Context与跨库Host能力的表达，不按目标语言区分

支持结构体、枚举、递归值类型及具体泛型实例。对象接口支持公开的同步或异步 `&self` 方法；有副作用的方法返回 `Result<TypedEffect<T>>` 携带逆操作

接口说明与限制见 [兼容层文档](../compat/README.md#自描述对象与自动导出)
