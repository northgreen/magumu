# composition_compat

为 `composition_core` 提供语言无关的组件契约及线程绑定执行适配器

同一Rust组件选择内置或FFI部署的正式接口、能力与装配说明见
[Rust组件双部署](../../doc/dev/compat/PORTABLE.org)。这是显式portable边界，不把任意宿主引用跨库传递

内核继续负责依赖解析、激活代次、资源记账和卸载顺序；兼容层在 Tokio `LocalSet` 上保存语言工厂、可调用句柄和非 Send 逆操作，无需工作线程、子进程或序列化 RPC

## 执行模型

在同一 LocalSet 中创建 `Runtime::new_local()` 和 `LocalExecutor::new()`。内核使用支持 Send 的代理身份；执行器把真实闭包、解释器对象和逆操作存入 Rc 管理的本地表。不会把解释器对象标记为 Send 或移到 Tokio 工作线程

每次调用在所属线程上合作式调度。脚本等待宿主操作时，分发器仍继续接收调用，因此 Rust → 脚本 → Rust 不会把分发器锁死。阻塞脚本仍会阻塞整个所属线程

## 契约

- `Definition`：有所有权的名称、后端标识、源码、注入接口和提供接口
- `Interfaces`：共享的版本化接口身份注册表；加载定义前先声明 `demo.events/v1` 等名称
- `Backend::load`：编译或加载定义，返回工厂 Endpoint；每次调用工厂创建新的激活
- `Loader::backend`：注册嵌入式解释器、FFI 适配器或其他执行实现
- `Loader::load`：运行时创建普通内核 Component，无需重新构建宿主
- `Loader::native`：通过相同组件契约暴露捕获 Rc 等线程绑定对象的 Rust 工厂
- `GuestContext::call/provide/invoke`：受管服务操作、服务发布和显式回调能力
- `Effect`：成功结果及可选本地逆操作；获取资源后输出转换失败时，`Effect::failed` 保留逆操作
- `TaskHandle`：合作式取消和可重复结果观察；取消等待者不会中止本地任务
- `StreamHandle` / `StreamSender`：有界 Value 流、背压和显式关闭；关闭优先于后续读写

传统 Endpoint 接口仍采用显式版本名称。自描述对象接口使用 `Contract`：命名空间、名称、非零主版本、类型表和方法签名，提供规范化 JSON 的 SHA-256 指纹。`Interfaces::declare_contract` 为它注册唯一服务槽，同名不同指纹直接报错，不覆盖已有提供者

`GuestContext::provide_object/require_object`复用相同的内核依赖和提供流程；
Rust类型化客户端和脚本动态客户端取得同一个对象，没有为目标语言另注册一份服务。
已有原生`Key<S>`可通过`Interfaces::bind_native(key, executor.dispatcher())`
导出，S使用通用接口宏即可；动态依赖指向原始Key的同一个服务槽，不复制提供者。
跨不同提供者或解析域传入旧代理时会拒绝身份错配，不静默转发

## 值与句柄

`Value`支持Null、Bool、Integer(i64)、Unsigned(u64)、Float(f64)、String、
Bytes、List、字符串键Map、名义Record/Variant、可调用Handle和Object。
进程内直接传递有所有权的值与句柄，不传语言对象指针；
JSON 仅用于描述发现

### 装配配置输入（2026）

JSON装配清单的`inputs`使用`assembly::input_json`，由
`#[serde(with = "composition_compat::assembly::input_json")]`直接序列化Value，
不手写宏生成的Record/Variant。输出始终使用显式v1封装，例如正有符号整数：

```json
{"$composition_input":{"version":1,"value":{"kind":"Integer","value":7}}}
```

`kind`覆盖Null、Bool、Integer、Unsigned、Float、String、Bytes、List、Map、
Record及Variant。Bytes的value是0至255的整数数组；Record的value包含
`type_name`和`fields`，Variant包含`type_name`、`case`和递归的`value`。
Map的value及Record.fields映射到同样带标签的子值。名义身份、字节、浮点与
正整数的有符号种类均保留。目标AssemblyDefinition仍按原Shape/types检查
字段集合、名义身份及数值位宽；编码不提供绕过输入契约的通道

普通JSON继续作为Data读取，非负整数为Unsigned；其中kind/type_name只是文本。
根对象出现保留键`$composition_input`就只能是完整封装，格式错误直接拒绝。
真实Map若含该键，使用上述serde入口编码为带标签Map即可，无歧义

所有能力（Object、Handle、Transport）及伪造能力标签都拒绝，宿主授权能力仍走
独立注入。封装版本、所有DTO字段、整数范围及重复JSON字段严格检查。
逻辑值最多32层、65536节点；单段字符串/字节/名称/键最多1MiB，累计最多16MiB。
JSON表示另限256层和120万个节点（字节数组元素也计数）；外层JSON解析器的
嵌套限制继续有效。序列化与反序列化执行相同预算，不扩大语言选项Data的能力

## 自描述对象与自动导出

### 稳定 DTO 与受限动态数据

固定请求、响应及业务错误使用 `#[derive(ComponentValue)]`，可在类型上声明
`#[component_value(name = "demo.request", version = 1)]`，其 Record/Variant 名义身份为
`demo.request/v1`。移动 Rust 模块或重命名 Rust 类型不会改变此身份。名称只接受非空 ASCII
字母、数字及 `._-`，版本为无后缀的非零 u32；两个选项都必填，重复属性、重复/未知选项、
字段或枚举分支上的属性均编译失败。显式稳定身份仅用于无泛型参数的具体 DTO，避免不同
泛型实例共享一个身份；未声明该属性的类型继续使用完整 Rust 类型名，保留原有泛型支持。
递归类型先登记占位，再展开字段，因此类型描述有限且共享同一引用

开放的工具参数等使用公开的 `composition_compat::Data`：Null、Bool、Integer(i64)、
Unsigned(u64)、有限 Float(f64)、String、Bytes、List、字符串键 Map。`into_value` /
`from_value` 直接转换同名 Value 分支，保留 Null、空列表、空 Map、字节和精确整数。
转换拒绝任何深度的 Object、Handle、Record、Variant、非有限浮点和超过 64 层的嵌套；
Map 内的 `kind` / `type_name` 只是数据，不解释为能力或协议标签

`Data::shape` 使用现有 `Shape::Dynamic`，受限数据校验由 Data 的双向转换执行；
裸 Value 的 Dynamic 边界仍可携带能力，不应拿裸 Value 绕过 Data 的受检分派。
固定 DTO 字段不会因此降为 Dynamic。固定二进制字段使用公开的 `Bytes(Vec<u8>)`，
其 Shape 为 Bytes；`Vec<u8>` 继续表示无符号整数 List

外部 HTTP/配置 JSON 使用显式 `Data::from_json(serde_json::Value)` 与
`data.into_json()`；它们逐分支直接转换，不通过文本或 serde 的 DTO 转换。
JSON 没有字节类型，Bytes 导出 JSON 明确报错。JSON 非负整数读为 Unsigned，负整数读为
Integer；该外部格式不保留正整数原有的有符号种类，组件内部的 Value 路径则完整保留

标准容器支持 Vec、字符串键 BTreeMap/HashMap、BTreeSet、定长数组、Box、Option、Result、
二元组和带 Clone 元素的 Rc/Arc。集合重复元素、数组长度不符、Option 名义身份错误均拒绝。
Rc/Arc 只复用数据契约；转换会消费唯一内容或克隆共享内容，不跨语言携带指针身份。
usize/isize 固定按 u64/i64 描述，解码时检查本机范围

桥接 `Result` 与业务 `std::result::Result` 仍为两层；`TypedEffect` 输出转换失败时
保留 undo。运行 `cargo test -p composition_compat -p composition_compat_macros` 可验证
递归身份、非法派生属性、数值极值、能力拒绝及实际 Runtime 清理

组件从声明、创建、装配到实际调用的完整说明见[组件接口指南](../../doc/dev/compat/COMPONENTS.org)，可运行 `cargo run -p core --example components`

业务装配使用composition_host重导出的derive(Component)：inject字段经ClientBinding生成唯一Dependency描述，install时自动声明并解析；input字段只接收宿主参数。接口宏仍只描述方法，不把依赖/安装/生命周期隐式混进对象调用协议

```rust
use composition_compat::{ComponentValue, component_interface, Result};

#[derive(ComponentValue)]
pub struct WindowOptions {
    title: String,
    floating: bool,
}

struct Service;

#[component_interface(namespace = "demo", name = "windows", version = 1)]
impl Service {
    pub async fn configure(&self, options: WindowOptions) -> Result<WindowOptions> {
        Ok(options)
    }
}
```

`ComponentValue` 自动生成结构体、枚举和具体泛型实例的值转换及类型描述，支持递归类型引用；集合、Option、Box、整数、字符串等使用通用实现。接口宏处理公开的 `&self` 同步或异步方法，生成契约、受检分派及 `ServiceClient` 类型化客户端。不为 Lua 等目标语言生成业务专属绑定

通过`Rc<Service>::export(executor, owner)`创建对象；
先注册`Service::contract()`，组件再在声明的提供接口上发布它。
`Object::invoke`或生成客户端调用均经过内核记账。
输入的参数个数、整数范围、字段集合和类型引用在调用前校验，输出也校验；
错误分别使用UnknownMethod、InvalidContract、InvalidValue、ContractMismatch

有副作用的方法返回 `Result<TypedEffect<T>>`，使用 `TypedEffect::new(value, undo)` 携带逆操作。普通 `Result<T>` 方法必须是无资源获取的操作，或通过受管子调用登记副作用。输出转换或校验失败不会丢弃 TypedEffect 中的逆操作

`ObjectRef<T>` 是同一对象的类型化 Rust 引用；构造时比较完整指纹。对象方法的动态签名按接口身份匹配，类型化引用转换再校验契约指纹。对象和回调属于受管能力（带激活代次与契约约束）；Object 在调用期间钉住所属激活，旧代次拒绝新调用

当前自动导出支持具体类型的固有impl、公开`&self`方法及显式Result返回类型；
泛型方法、裸引用参数、union和可变self不会隐式抹除为不安全动态对象。
新Rust实现仍需编译自己的模块，但无需重新编译宿主，
原生动态库使用[composition_native](../compat-native/README.md)的稳定C ABI

运行时服务名使用`contract_at`、`export_owned`和生成客户端的`new_at`，
只改变根接口身份。`#[component_method(name = "wire-name")]`保留协议名称映射；
客户端`in_context`保留原对象和身份，只重绑定本次实际调用上下文。
已知对象参数使用`ObjectRef<T>`，明确的Dynamic边界才使用`Value`

## 原生策略与内核对象

`bind_native_with::<S, M>`使用原生`Metadata::merge`合并M，
M通过ComponentValue提供运行时描述和值转换。
`GuestContext::intercept/update_intercept`为原生服务派生或实时更新View；
它们不会把业务合并语义替换成通用Map合并。
`describe_metadata`提供元数据契约，非法字段或类型在更新前被拒绝

接口宏的参数中可包含 `GuestContext`，它由调用器注入，不成为模型/脚本可伪造的参数；方法可通过 `ctx.metadata()` 读取本轮实际合并值。生成的类型化客户端同样无需传入该参数

`Kernel::new(Rc<Loader>, executor).context(owner)` 导出普通自描述上下文对象，所有语言都可使用现有通用代理：

| 对象 | 方法 |
|---|---|
| context | identity、describe、describe_metadata、require、call、invoke、provide、view、task、stream |
| view | isolate、intercept、update、spawn |
| fiber | retire（只能操作调用者拥有的子组件） |
| task | result、cancel |
| stream | send、next、close |

宿主决定是否授予Kernel对象及Loader中哪些后端可用。
spawn接收带名义身份的`Definition`协议值，不通过JSON传输组件载荷；
依赖与提供接口仍经过内核校验。View隔离、原生策略、子实例归属和LIFO清理
不因调用语言变化。流容量1～65536，结果用item/end分支区分结束与Null；
任务结果可重复观察，取消不撤销已经被内核接受的副作用

跨语言激活支持迭代边界：工厂返回type_name为`composition.activation`、
case为`continue`且value为`Handle(next)`的Variant时，
下一步通过内核Step::Continue调度。每步逆操作先由内核记账，
再检查下一边界，最后按LIFO清理

Endpoint 是引用计数的不透明能力，闭包留在所属执行器表中。最后一个句柄释放时排队回收；在途调用保留闭包直到完成。只能通过 GuestContext 调用 Endpoint，使内核接管已接受的资源获取，并在返回结果前登记逆操作

后端把导出函数绑定到创建它的激活。`GuestContext::pin_installed` 获取内核在途租约，阻止所属实例在调用期间完成卸载。LuaJIT 对每个导出函数采用此方式，在所属代次结束后拒绝保留的旧句柄。原生适配器导出归属于组件的句柄时应遵循同样规则；执行器端点本身是宿主能力，没有隐式组件所有者

服务处理器接收**调用者**的 GuestContext，这是调用者声明能力的显式委托，不代表自动获得提供者依赖。回调调用同样使用发起组件的记账作用域。不要把句柄交给不应持有该能力的使用者

## 清理与取消

本地逆操作接收新的清理 GuestContext，保留接口注册表和原已提交依赖，可以捕获解释器函数和 Rc 资源

取消调用者或等待静止超时，不会丢弃已接受的本地资源获取。输出转换错误在已记录的内核副作用内传递，在错误到达脚本前保留清理责任

关闭顺序必须为：

1. 等待组合运行时 shutdown
2. 等待执行器 close
3. 退出 LocalSet 和外层 Tokio 运行时

存在在途工作、未完成逆操作或清理失败时，`close` 返回 `ResidualEffects`。只有安全关闭后才清空可调用表，故障解释器不会通过此路径强制恢复。关闭后定义和句柄不可继续使用

宿主与脚本回调必须合作式执行，返回错误时具备失败原子性，或在失败前通过 Context 登记已成功子副作用。任意外部写入、原生崩溃和对外发送不在恢复保证内

## 示例

```sh
cargo run -p core --example lua
cargo test -p composition_compat
```

参阅 [LuaJIT 后端](../compat-lua/README.md) 和[协作示例](../core/examples/lua.rs)
