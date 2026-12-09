# composition_native

`NativeLibrary::open_versioned`为自包含动态库建立不可变临时代码映像，防止同路径重新编译覆盖在途代码或被dlopen缓存复用。映像随最后代码租约释放，Faulted清理仍保留映像。app模块管理默认使用此方式，原模块不应依赖相对原目录的共享库搜索

通过版本化 C ABI 加载可信原生组件。宿主只编译通用加载器；新 Rust 类型和实现单独编译为动态库，运行时加载，无需重新编译宿主或增加 Lua 专属绑定

## 可运行示例

先构建宿主，再单独构建模块：

```sh
cargo build -p composition_native --example host
cargo build --offline --manifest-path packages/compat-native/examples/module/Cargo.toml --target-dir target
./target/debug/examples/host target/debug/libcomposition_native_demo.so packages/compat-native/examples/module/client.lua
```

以上路径适用于 Linux；macOS 使用 `.dylib`，Windows 使用 `.dll`。当前实际验证平台是 Linux

宿主会发现 `demo.greeter/v1`，运行 Lua 客户端并检查新 Record 及 `u64::MAX`，最后输出“已清理全部模块实例”。模块独立 Cargo workspace 只用于示范单独构建，产物仍通过 `--target-dir target` 复用构建目录

## 同一组件内置或外置

共享业务crate使用`component_interface(..., portable)`和
`#[component(portable)]`，只声明一次业务方法、输入与依赖。
详见[中立接口与输入边界](../../doc/dev/compat/PORTABLE.org)

cdylib薄入口仅选择共享组件；以下摘录中的`shared`是业务crate：

```text
fn module() -> composition_native::sdk::Module {
    composition_native::sdk::Module::from_component::<shared::Greeter>()
}
composition_native::export_module!(module);
```

`create`和ABI`Describe`只构造/读取模块工厂，不执行业务初始化。
宿主通过现有`NativeLibrary`取得受管模块根Object，再调用
`Application::prepare_component_module`读取完整装配描述，
使用`install_prepared`或`install_prepared_in`挂到同一个core所有权树。
依赖只在激活时按冻结契约授予；子图仍由宿主挂载，不建立第二个Runtime

固定宿主后晚编译模块、同源内置对照和失败回执测试：
`cargo test -p composition_native --test shared`。
正式业务源码在`../dual-components/src/lib.rs`，两条路径使用同一个生成Client。
`tests/fixtures/shared_component.rs`仅提供旧测试角色名的别名，
`../dual-components/module.rs`提供同包独立cdylib example薄入口，业务库保持rlib。
正式example使用`cargo build -p composition_dual_components --example composition_dual_components_module`
构建，开发产物位于共享`target/debug/examples/`。固定宿主回归仍创建独立临时
cdylib fixture，待宿主固定后编译同源入口并引用业务rlib。
`shared`测试包含内置对照，不能作为宿主未知实现的证明。
`tests/fixed_product.rs`固定未知宿主后晚编译正式工具展示器薄入口，
检查宿主SHA-256、最终符号及Linux物理映像释放；两个测试入口共享进程级锁，
避免默认并行测试污染全进程映像计数。
通用未知模块场景另见`tests/dynamic.rs`。以上物理观测的平台边界为Linux（2026）

`Module::from_shared`只导出完整portable接口对象；
`Module::from_component`还导出同源输入、依赖、多接口、初始化和子图工厂。
没有portable声明的宿主私有方法不能借此出口跨库，编译时明确拒绝

## 自动导出普通数据方法

```rust,ignore
use composition_compat::{ComponentValue, component_interface, Result};
use composition_native::sdk::Module;
use std::rc::Rc;

#[derive(ComponentValue)]
pub struct Request { text: String, sequence: u64 }

struct Service;

#[component_interface(namespace = "demo", name = "service", version = 1)]
impl Service {
    pub async fn echo(&self, request: Request) -> Result<Request> { Ok(request) }
}

fn module() -> Module { Module::from_export(Rc::new(Service)) }
composition_native::export_module!(module);
```

Cargo 库类型为 `cdylib`。类型转换、类型描述和方法分派由通用宏生成，不需要手写接口名分支或 Lua UserData。宿主从模块取得契约并注册到 `Interfaces`，通过普通 `Loader::backend` 加载；得到的 Component 使用相同的依赖、代次和资源管理

`Module::from_export` 自动导出不依赖宿主 GuestContext、
不返回本地 TypedEffect 的数据方法。其契约只包含实际支持的方法，
不把不可调用的方法伪装成可用。完整双部署使用上述中立接口；
特殊低层原生模块可使用下面的 SDK；
不能把本地 GuestContext、Future 或 LocalUndo 按 Rust ABI 搬到另一个库

## 能力、异步与副作用

需要能力和副作用时，使用同样不依赖目标语言的 `native_interface`，由宏自动生成原生SDK分派：

```rust,ignore
use composition_compat::ComponentValue;
use composition_native::{native_interface, sdk::{Module, Host}, typed::{Callback, NativeResult}};
use std::rc::Rc;

#[derive(ComponentValue)]
pub struct Request { text: String, sequence: u64 }
struct Service;

#[native_interface(namespace = "demo", name = "service", version = 1)]
impl Service {
    pub async fn relay(&self, host: Host, callback: Callback, value: Request) -> NativeResult<Request> {
        host.sleep(1).await?;
        callback.call(&host, value).await
    }
}
fn module() -> Module { Module::from_native(Rc::new(Service)) }
composition_native::export_module!(module);
```

`Host`由宿主调用链注入，不是可伪造的协议参数。业务数据继续使用ComponentValue；
Callback、RemoteObject是已委托能力，PublishedObject和PublishedCallback表示模块导出的能力。
`Host::publish`可导出另一个带宏的Rust对象，
`publish_typed_callback`自动转换回调参数和结果；
这些都不要求逐语言绑定或手写方法分派

有副作用的方法返回 `NativeResult<EffectValue<T>>`，`EffectValue::new(value, inverse)` 把逆操作交给模块回执表；结果转换失败也保留inverse。它与宿主的TypedEffect语义一致，但逆操作通过稳定ABI执行，不跨库传GuestContext

`Module::new(contract, handler)` 支持完整的动态 Wire 协议：

- 基础值、精确 i64/u64、Bytes、集合、Record 和 Variant
- `Wire::Host`：宿主明确委托的对象或回调能力
- `Wire::Guest`：模块对象能力，携带自身契约
- `Host::call`：异步调用已委托对象；回调使用方法名 `$call` 和一个值参数
- `Host::object`：运行时创建新对象，宿主自动生成代理
- `Host::callback`：返回模块函数能力，宿主自动生成受代次约束的Endpoint
- `Host::release`：释放不再需要的宿主能力；未释放能力最多保留到模块实例销毁
- `Host::sleep`：委托宿主定时等待；模块无需另建 Tokio 运行时
- `NativeEffect`：结果与可选逆操作，逆操作转成模块内一次性回执

模块 future 每次只轮询一小步，等待宿主调用时返回 HostCall，等待本地进展时返回 Pending；宿主让出执行后继续轮询。支持原生→Lua→同一个原生模块的重入：每个请求拥有独立 future 与恢复通道，不跨 await 持有模块借用

模块方法本身必须非阻塞，不在一次 poll 中调用阻塞 I/O 或无限循环。SDK 不保证模块私有 Tokio/其他异步运行时的反应器会自动被宿主驱动；定时、I/O 等通过明确委托的宿主能力完成，或由模块自行提供非阻塞反应器

有副作用时使用 `NativeEffect { value, undo }`。
输出转换或宿主输出校验失败，回执仍交给内核保存，消费者退役时执行。
调用者取消只取消等待，不丢弃已接受操作。领域错误可以使用带契约的 Variant/Result；
协议执行错误使用 `NativeRemote`，协议、ABI状态和版本错误分别使用
`NativeProtocol`、`NativeAbi`、`UnsupportedAbi`

## ABI 与生命周期

入口符号为 `composition_module_v2`，返回 `#[repr(C)] NativeApi`，`ABI_VERSION = 2`。版本 2 的函数表包含：

- `create`：创建不透明模块实例；必须无外部副作用
- `step`：借用输入字节，调用宿主 writer 交出响应，再返回状态码
- `destroy`：由模块释放自己的实例、容器与内存

边界只传 C 函数指针、长度、临时字节指针和不透明实例指针。不跨边界传 Rust String、Vec、trait object、Future、TypeId 或分配器所有权。writer 必须恰好调用一次，立即复制完整响应，模块在回调返回后可释放原缓冲。重复、空指针或超长输出作为协议故障保留会话和代码

ABI v2 只接受 MessagePack，不探测或回退 JSON。旧 `composition_module_v1` 模块在加载时返回 `UnsupportedAbi(1)`，不调用旧函数表；新入口中的错误版本同样在 `create` 前拒绝。所有旧开发模块须重新编译，业务组件契约版本与 ABI 版本分别管理

### 二进制消息规范

帧为 MessagePack 二元数组 `[2, payload]`，固定前缀字节 `92 02`，不接受另一种整数宽度的版本编码。payload 使用命名字段 Map，字段键都是 UTF-8 字符串；枚举使用显式字符串标签，不使用 Rust 枚举序号。完整规范见 [WIRE.org](../../doc/dev/compat-native/WIRE.org)

解码先进行不构建值树的完整帧校验，再进入 Serde。
限制：帧 16 MiB、嵌套深度 64、单容器 65,536 项、值节点 262,144、
单字符串 1 MiB、单二进制值 8 MiB。长度声明在复制/分配前检查。
拒绝尾随字节、重复 Map 键、未知标签/字段、整数枚举序号、坏版本、截断、
非法 UTF-8、扩展/保留标记与 NaN/Infinity；Bytes 必须使用 MessagePack bin。
编码 writer 在进入子容器/复制 blob 前检查深度和长度，限制帧增长，
再执行相同完整帧校验

`export_module!` 捕获 Rust unwind panic，返回 ABI 状态，不让 panic 越过 C 边界。`panic=abort`、段错误、伪造指针、恶意动态库和违反内存契约的代码不受保护，所以 `NativeLibrary::open` 是明确的 unsafe 可信代码边界

对象、在途 future 和未完成逆操作持有库租约；最后一个模块对象视图释放后，非根对象会发送 Release。替换组件后旧代次拒绝新调用，不能把旧句柄转发到同名新对象。根实例销毁后才允许真正卸载库。`try_close` 在仍有活实例时返回原 Library，不能强制卸载

逆操作失败、ABI panic 或响应损坏时保留实例和库代码，不自动重试一次性逆操作；内核/执行器显示 Faulted/ResidualEffects。故障保留可能持续到进程退出，这是避免仍有原生资源或回执时卸载代码的安全行为

## 验证

```sh
cargo test -p composition_native
cargo test -p composition_native --lib json_messagepack_callback_baseline -- --ignored --nocapture
```

`tests/dynamic.rs` 在测试宿主已经编译完成后，才生成并单独编译两个未知原生模块，比较宿主二进制 SHA-256 确认未变；覆盖自动导出、Lua双向重入、精确整数、异步挂起、结果校验失败的逆操作、模块替换、旧代次拒绝、清理归零、正常卸载和清理失败禁止卸载

自动导出模块还覆盖Host注入、接收Lua回调、向Lua返回原生回调、新建原生对象和EffectValue回执，业务代码没有手写方法名分派

`tests/abi.rs` 检查无效消息、panic不越过ABI，
以及响应内存在模块销毁后仍由宿主合法持有。
`tests/version.rs` 在 Linux 上独立编译 C 函数表，检查旧入口和坏版本均在实例化前拒绝。
codec 单测使用独立 golden 字节、畸形帧、精确整数和 Bytes；
SDK 单测通过实际二进制往返检查恢复顺序和回执一次性。
整个测试使用本地编译器及回环调用，不连接模型服务

可选 benchmark 对同一带回调能力的工具结果请求对照原 JSON 与完整 ABI v2 编码/解码，输出迭代次数、字节数和实际耗时；不测量或推测分配量、峰值内存。该微基准不代表端到端 UI 或模型延迟
