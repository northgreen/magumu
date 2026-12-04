# Rust 组件双部署

portable 方法的所有参数和结果（含 CallEffect 内值）必须实现
`PortableValue`。标量、Data、Bytes 以及标准容器已有实现；容器要求其
元素也可移植。业务 DTO 使用 `#[derive(ComponentValue, PortableValue)]`，
每个字段及枚举分支均经类型检查，不依赖签名文本黑名单。
类型别名不会改变证明。普通 ComponentValue 的本地 Endpoint / ObjectRef
支持保持不变；可移植能力使用 Callback / ServiceRef。

```rust
use composition_compat::{ComponentValue, PortableValue};
use composition_compat::portable::{Callback, ServiceRef};
#[derive(ComponentValue, PortableValue)]
struct Request<T> { callbacks: Vec<Option<Callback>>, payload: T }
#[derive(ComponentValue, PortableValue)]
enum Reply<T> { Empty, Data { payload: T } }
#[derive(ComponentValue, PortableValue)]
struct Chain<T> { value: T, next: Option<Box<Chain<T>>> }
fn prove<T: PortableValue>() {}
prove::<Request<String>>();
prove::<Reply<Vec<Option<u64>>>>();
prove::<Chain<String>>();
```

判定依据是实际类型，不禁止碰巧同名的合法别名：

```rust
use composition_compat::{Result, component_interface};
type Endpoint = composition_compat::portable::Callback;
struct Api;
#[component_interface(namespace="check", name="alias", version=1, portable)]
impl Api {
    pub fn relay(&self, callback: Endpoint) -> Result<Endpoint> { Ok(callback) }
}
```

普通本地接口继续接受原句柄及其 DTO，不强加 portable 证明：

```rust
use composition_compat::{
    ComponentValue, Endpoint, ObjectRef, Result, component_interface,
};
struct Target;
#[component_interface(namespace="check", name="target", version=1)]
impl Target { pub fn ready(&self) -> Result<()> { Ok(()) } }
#[derive(ComponentValue)]
struct LocalDto { callback: Endpoint, service: ObjectRef<Target> }
struct LocalApi;
#[component_interface(namespace="check", name="local_api", version=1)]
impl LocalApi {
    pub fn relay(&self, value: LocalDto) -> Result<LocalDto> { Ok(value) }
}
```

泛型 DTO 只为可移植的具体实例提供证明：

```compile_fail,E0277
use composition_compat::{ComponentValue, PortableValue, Endpoint};
#[derive(ComponentValue, PortableValue)]
struct Request<T> { value: Vec<Option<T>> }
fn prove<T: PortableValue>() {}
prove::<Request<Endpoint>>();
```

显式派生也不能为本地能力伪造证明：

```compile_fail
use composition_compat::{ComponentValue, PortableValue, Endpoint};
type Local = Endpoint;
#[derive(ComponentValue, PortableValue)]
struct Invalid { callbacks: Vec<Option<Local>> }
```

```compile_fail
use composition_compat::{ComponentValue, PortableValue, Endpoint};
type Local = Endpoint;
#[derive(ComponentValue, PortableValue)]
enum Invalid { Empty, Callback { value: Option<Vec<Local>> } }
```

```compile_fail
use composition_compat::{
    ComponentValue, PortableValue, ObjectRef, Result, component_interface,
};
struct LocalApi;
#[component_interface(namespace="check", name="local", version=1)]
impl LocalApi { pub fn ready(&self) -> Result<()> { Ok(()) } }
type Local = ObjectRef<LocalApi>;
#[derive(ComponentValue, PortableValue)]
struct Invalid { objects: Vec<Option<Local>> }
```

## 类型边界回归（2026）

别名不能让本地端点进入参数：

```compile_fail
use composition_compat::{Endpoint, Result, component_interface};
type Local = Endpoint;
struct Api;
#[component_interface(namespace="check", name="alias_arg", version=1, portable)]
impl Api {
    pub fn accept(&self, value: Local) -> Result<()> { Ok(()) }
}
```

别名不能让本地端点进入返回值：

```compile_fail
use composition_compat::{Endpoint, Result, component_interface};
type Local = Endpoint;
struct Api;
#[component_interface(namespace="check", name="alias_out", version=1, portable)]
impl Api {
    pub fn produce(&self) -> Result<Local> { unreachable!() }
}
```

对象别名不能进入嵌套参数或返回值：

```compile_fail
use composition_compat::{ObjectRef, Result, component_interface};
struct LocalApi;
#[component_interface(namespace="check", name="local", version=1)]
impl LocalApi { pub fn ready(&self) -> Result<()> { Ok(()) } }
type Local = ObjectRef<LocalApi>;
struct Api;
#[component_interface(namespace="test", name="object_arg", version=1, portable)]
impl Api {
    pub fn accept(&self, value: Vec<Option<Local>>) -> Result<()> { Ok(()) }
}
```

```compile_fail
use composition_compat::{ObjectRef, Result, component_interface};
struct LocalApi;
#[component_interface(namespace="check", name="local", version=1)]
impl LocalApi { pub fn ready(&self) -> Result<()> { Ok(()) } }
type Local = ObjectRef<LocalApi>;
struct Api;
#[component_interface(namespace="test", name="object_out", version=1, portable)]
impl Api {
    pub fn produce(&self) -> Result<Option<Vec<Local>>> { Ok(None) }
}
```

普通 DTO 仍能用于本地接口，但不能隐式成为 portable 参数或输出：

```compile_fail
use composition_compat::{ComponentValue, Endpoint, Result, component_interface};
#[derive(ComponentValue)]
struct Dto { value: Vec<Option<Endpoint>> }
struct Api;
#[component_interface(namespace="check", name="dto_arg", version=1, portable)]
impl Api {
    pub fn accept(&self, value: Dto) -> Result<()> { Ok(()) }
}
```

```compile_fail
use composition_compat::{ComponentValue, Endpoint, Result, component_interface};
#[derive(ComponentValue)]
struct Dto { value: Option<Vec<Endpoint>> }
struct Api;
#[component_interface(namespace="check", name="dto_out", version=1, portable)]
impl Api {
    pub fn produce(&self) -> Result<Dto> { unreachable!() }
}
```

`component_interface(..., portable)` 与 `#[component(portable)]` 显式选择
可部署边界。同一业务 crate 只声明一次方法、依赖和输入；内置安装与独立
cdylib 入口复用这份声明。业务 crate 不依赖动态加载器

## 固定工作域装配

固定域让多个组件共享线程，同时将真实对象留在创建它的 LocalSet。
这与 portable 的双部署选择是两个边界：跨 worker 使用受管代理，跨动态库
继续使用既有 C ABI 与代码租约；共享状态权威保持唯一。

### 1. 配置并选择执行域

先启动 `Application`，再于业务准入前调用
`Application::configure_execution(ExecutionSettings)`。相同设置重复调用
幂等，已配置预算的修改返回 `Error::InvalidDefinition`。配置事务归应用
持有，观察者取消后仍完成提交或候选清理，shutdown 会接管尚在推进的事务。
应用字段与范围见 [执行预算](../app/CONFIGURATION.md#多线程执行预算)。

从 `Application::workers()` 取得固定域代理，显式选择目标 WorkerDomain。
`Application::provide_on` 只接受本应用拥有的域；异应用域返回
`Error::InvalidDefinition`，尚未配置或已关闭的入口返回 `Error::Closed`。
Factory 捕获须为 Send，真实对象在目标域内构造，可使用 Rc 等亲和状态。

### 2. 保留调用身份与资源记账

使用 `GuestContext::execute` 将 Send 工厂投递给目标 dispatcher，由目标域
创建 !Send future；堆捕获使用 `execute_sized` 显式申报字节。普通 execute
只计算闭包本体，String、Vec 等堆容量须由调用方纳入申报。

工厂返回完整 Effect，由原 core 登记逆操作；caller、owner 和目录授权链
继续沿原调用传递。准入同时约束每域排队项数、输入字节和等待者，命令
取出后归还排队预算。等待结束后复核授权，撤权保留
`Error::CapabilityRevoked`；等待者满保留 `Error::Busy`，单次输入超限保留
`Error::PayloadTooLarge`。禁止将这些类型统一降为字符串激活错误。

目标域需要宿主视图时，发送 `Application::execution_handle()`，调用
`ExecutionHandle::local(executor)` 建立 LocalHost。该视图提供数据观察和
局部 ExecutionScope；应用关闭权仍归 Application 所有者。scope_in 仅接受
同一 Runtime 的父代次，require/call 继续经 core。显式 close 确认作用域
清理，最后一个克隆的 Drop 仅请求 dispose。

### 3. 分离纯计算与组件副作用

`Application::compute()` 的克隆跨域共享同一个有界 CPU 池。它在创建时
固定当前 Tokio Handle；离线构造延迟到首次提交绑定。`ComputePool::run`
接收拥有型数据和显式输入字节，结果限额由接收方管理。闭包只执行纯计算，
资源获取、授权和逆操作继续经受管服务接口。

`ComputeStatus` 的 active、waiting、closed 供等待反馈和资源核对使用。
等待 future 被丢弃会取消尚未接受的提交；接受后的真实闭包继续持有项数、
字节和 CPU 许可直至结束。close 停止准入并排空已接受闭包，所属 Tokio
运行时须保持存活；该机制采用协作边界，任意 CPU 代码仍需自行设计取消点。

### 4. 关闭与替换

先停止业务、退役所有权树并清理 core，再关闭主 executor、排空 compute，
最后关闭 WorkerPool。根入口停止后，已受理票据、私有调用链回调与清理
仍可推进，外部调用方无法伪造延续令牌。core 清理失败保留 Faulted，
executor 有残余工作时返回 `Error::ResidualEffects`，故障路径保留代码保活。

WorkerPool::close 成功后 join 全部线程，待 TLS 析构后释放 keep_alive guard。
Drop 只保全代码映像，显式关闭才确认回收。活对象保持原线程亲和，换域须
重建或替换组件。统一 core 服务槽 cutover 可以跨域切换代理；
`Publication::stage_local` 的本地附属状态须在注册线程提交，跨 worker 明确拒绝。
原生/Lua 的既有线程隔离、原生代码租约和 Mermaid 进程硬限制继续生效。

## 接口与组件

```rust
use composition_compat::{Component, Result, component_interface};
use composition_compat::portable::{CallContext, CallEffect};
use std::{cell::Cell, rc::Rc};

#[derive(Component)]
#[component(portable, input_name = "demo.greeter.inputs")]
struct Greeter {
    #[input]
    prefix: String,
    #[state]
    live: Rc<Cell<u64>>,
}

#[component_interface(
    namespace = "demo", name = "greeter", version = 1, portable
)]
impl Greeter {
    pub async fn greet(
        &self,
        context: CallContext,
        name: String,
    ) -> Result<CallEffect<String>> {
        context.sleep(1).await?;
        self.live.set(self.live.get() + 1);
        let live = self.live.clone();
        Ok(CallEffect::new(
            format!("{}{name}", self.prefix),
            Box::new(move |_| Box::pin(async move {
                live.set(live.get() - 1);
                Ok(())
            })),
        ))
    }
}
```

- `#[input]`：可克隆 `ComponentValue` 数据，prepare 检查完整 Shape，
  拒绝任何嵌套对象/回调。`input_name` 固定 Inputs 的 wire 名义身份
- `#[state]`：激活时 `Default` 构造，不进入输入；
  `#[state(create = make_state)]` 调用具名 `fn(&Inputs) -> Result<State>`
- `#[inject]`：使用生成 Client；动态 `identity` 只在 prepare 求值一次，
  声明与激活绑定共用同一 `Dependency`，重复依赖按完整指纹去重
- `initialize`：具名异步 `fn(Self, CallContext) -> Result<CallEffect<Self>>`；
  已获取资源后失败应放进 `CallEffect.value`，不能先用 `?` 丢弃 undo
- 多接口使用同一声明的 `contracts` / 同步 `exports` 具名函数。
  exports 接收 `Rc<Self>, CallContext`，返回 `Result<Vec<ServiceObject>>`；
  各门面应共享此 `Rc<Self>`，不可复制状态权威
- `children`：prepare 表达式返回 `Vec<PreparedComponent>`；子节点始终由宿主
  core 所有权树挂载、等待和回收，模块不自行建立应用图

## 同语义能力与回执

生成 Client 在两种部署中使用同一套语义方法。内置消费者仍可传入
`Object, GuestContext`；共享业务代码使用 `ServiceObject, CallContext`。
`in_context` 只替换实际调用者，不重新发现服务或改变代码 owner

已知对象使用 `ServiceRef<T>`，保留 `Shape::Object` 与完整契约指纹。
回调使用 `portable::Callback`，通过 `call` 显式委托。
`CallContext` 只允许调用已有能力、发布当前代码的对象/回调与宿主计时；
不暴露全局目录、Runtime、Application 或宿主内存

同一CallContext中的并发宿主调用由原生桥非阻塞排队，避免把低层Host单槽
限制变成业务busy错误；不同模块请求仍分别轮询。此适配不承诺同一请求内
并行执行多个I/O，业务回调应使用传入的新上下文，不捕获旧调用者通道

`CallEffect<T>` 是两种部署共同的释放责任。结果转换失败仍保留 undo；
内置由 core 登记，外置经 ABI v2 回执交回同一个 core。
取消结果观察不取消已经接受的调用。清理接收真实清理上下文；
清理失败保留 Faulted 和代码，不能强行卸载

共享业务的 `Result<T, E>` 数据分支按原契约传输。
中立调用的常见 `Error` 分类使用版本化二进制错误信封，保留撤权、关闭、
契约、业务错误及 InvalidValue 地址。`ValueType` 保留类别，跨库说明使用
`remote value`；ABI 故障、任意内核快照和低层原生文本错误沿用明确的
`NativeAbi` / `NativeProtocol` / `NativeRemote` 边界

## 迁移边界

纯数据组件可直接选择 portable；依赖和能力组件迁移到上述中立类型。
既有 `GuestContext`、`TypedEffect`、`ObjectRef`、`Endpoint`、SDK `Host`
不能混进 portable 方法。签名不支持会编译失败，不会悄悄删除方法

直接持有 `Rc<Ui>` 等宿主私有 Inputs 的原 ComponentAssembly 保持本地可用。
需要外置时，应把访问收口为已授予的能力；不能序列化任意内存、文件或闭包。
`#[state]` 可以持有组件自有 `Rc` 状态，不意味着宿主资源自动变得可移植

旧 `Module::from_export` 仍只支持数据方法子集，不是完整组件出口。
完整模块使用 `Module::from_component`；低层 `native_interface` 保留为
特殊 SDK 模块入口。以上 Rust trait 和 future 都只在各自二进制内部使用，
C ABI 仍交换二进制消息，不传 Rust ABI

装配入口见 [host](../../host/README.md)，动态模块入口见
[compat-native](../../compat-native/README.md)。完整同源运行用例位于
`compat-native/tests/fixtures/shared_component.rs` 和 `tests/shared.rs`
