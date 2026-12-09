# composition_compat_macros

为 Rust 组件生成语言无关的类型描述、值转换、对象分派与类型化客户端，通过 `composition_compat` 使用，无需直接依赖此包

```rust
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

生成客户端保留原方法的领域文档，并补充受管调用、严格转换及取消语义。
构造客户端时检查完整指纹；`in_context`只改变调用记账上下文，
不重新查目录、替换对象或授予代码 owner 的依赖权限

GuestContext参数由运行时注入，不成为公开参数。
portable_contract和dispatch_portable排除GuestContext及TypedEffect方法，
不按能力Shape过滤。[原生动态模块SDK](../compat-native/README.md)的
from_export调用者须保证参数与结果为纯数据；能力值转换会失败，
涉及能力或逆操作时使用SDK的显式能力及回执协议

本页示例通过composition_compat的crate文档进入实际doctest

`native_interface`为独立动态模块生成NativeExport，Host参数由SDK注入；
Callback、对象和EffectValue同样自动转换及分派。
与component_interface使用相同的ComponentValue数据定义，
区别只在进程内Context与跨库Host能力的表达，不按目标语言区分

支持结构体、枚举、递归值类型及具体泛型实例。对象接口支持公开的同步或异步 `&self` 方法；有副作用的方法返回 `Result<TypedEffect<T>>` 携带逆操作

具体 DTO 可通过 `#[component_value(name = "demo.request", version = 1)]` 固定
`demo.request/v1` 名义身份；省略时保留完整 Rust 类型名。属性必须完整且唯一，名称接受
ASCII 字母/数字/`._-`，版本是无后缀非零 u32；未知选项、字段/分支属性及稳定身份的泛型声明
均编译失败。受限开放数据使用 `composition_compat::Data`，二进制字段使用 `Bytes`，
无需给固定 DTO 加 JSON 序列化旁路

接口说明与限制见 [兼容层文档](../compat/README.md#自描述对象与自动导出)

显式 `portable` 接口的参数和输出必须实现 `PortableValue`。
业务 DTO 同时派生 `ComponentValue, PortableValue`，逐字段检查别名和容器，
能力使用 `Callback` / `ServiceRef`。普通本地 `ComponentValue` 不受此约束。
完整双部署示例见 [Rust 组件双部署](../../doc/dev/compat/PORTABLE.org)
