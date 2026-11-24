# Rust 组件双部署

`component_interface(..., portable)` 与 `#[component(portable)]` 显式选择
可部署边界。同一业务 crate 只声明一次方法、依赖和输入；内置安装与独立
cdylib 入口复用这份声明。业务 crate 不依赖动态加载器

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

装配入口见 [host](../host/README.md)，动态模块入口见
[compat-native](../compat-native/README.md)。完整同源运行用例位于
`compat-native/tests/fixtures/shared_component.rs` 和 `tests/shared.rs`
