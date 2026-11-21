# 组件接口、创建与装配

接口描述和组件生命周期是两件事：`component_interface` 生成对象协议，`Application` 把对象工厂装配成由 core 管理的组件

可运行的完整例子：

```sh
cargo run -p example --bin components
```

源码在 [example/src/bin/components.rs](../example/src/bin/components.rs)，包含两个真正依赖和调用的服务，最后检查执行器资源归零

## 1. 声明接口并定义实现

```rust,ignore
struct Echo;

#[component_interface(namespace = "demo", name = "echo", version = 1)]
impl Echo {
    pub fn echo(&self, text: String) -> Result<String> {
        Ok(text)
    }
}
```

这是一处定义，产生：

- `demo.echo/v1` 的 `Contract`：方法、参数、返回类型及指纹
- 参数转换和方法分派，不需要再写 `match method`
- `EchoClient`：调用方直接使用 `echo(text).await`

此时没有运行实例。普通 struct 保存实现和状态，宏不替它创建 Runtime、授予权限或装配依赖

## 2. 创建对象并装配成组件

```rust,ignore
application
    .provide(Echo::contract(), |owner, executor| {
        Box::pin(async move {
            Rc::new(Echo).export(&executor, owner)
        })
    })
    .await?;
```

这里才发生实际装配：

1. `provide` 根据契约定义提供项，将工厂挂到应用根
2. core 在依赖满足时激活工厂
3. `Rc::new(Echo)` 创建实现，`export` 发布原代次的对象
4. 返回的 `Service` 用于管理这项已安装服务

工厂只解析依赖、创建具名对象并登记必要清理，不内联业务分派或长生命周期循环。构造失败要沿原作用域回收，不能把“登记了契约”当成“服务已可用”

## 3. 声明并取得依赖

依赖 Echo 的 Greeter 使用 `provide_with`，需要显式声明 Echo：

```rust,ignore
application
    .provide_with(
        Greeter::contract(),
        vec![Echo::interface_id().key()],
        |owner, executor| {
            Box::pin(async move {
                let object = owner.require_object(&Echo::interface_id().key()).await?;
                let echo = EchoClient::new(object, owner.clone())?;
                Rc::new(Greeter { echo }).export(&executor, owner)
            })
        },
    )
    .await?;
```

依赖解析、激活、退役和逆操作仍属于 core。一个状态权威需要同时提供公开和受限接口时，使用 `provide_bundle_in` 发布多个对象，共享一份实现状态，不拆成两个权威

## 4. 使用生成客户端

```rust,ignore
let interface = Greeter::interface_id().key();
let caller = application.scope("example.caller", vec![interface.clone()]).await?;
let object = caller.require(&interface).await?;
let greeter = GreeterClient::new(object, caller.context())?;
let reply = greeter.greet("世界".into()).await?;
caller.close().await?;
```

客户端构造会核对完整契约指纹，调用仍经过 core，不返回原始 `Rc<Greeter>`。Lua 和原生模块使用同一个对象协议，Rust 的生成客户端不要求另一份语言专用服务

服务需要继续调用依赖时，方法接收注入的 `GuestContext`：

```rust,ignore
pub async fn greet(&self, caller: GuestContext, name: String) -> Result<String> {
    self.echo.in_context(caller).echo(format!("你好，{name}")).await
}
```

`GuestContext` 不进入 wire 参数，也不出现在生成客户端的参数中。`in_context` 只更换此次调用的记账上下文，保留原对象及代次，不重新解析同名服务、不增加权限

## 5. 运行时身份与对象能力

模型别名、工具名、API type 和语言名可以在运行时变化，方法集合仍由宏定义：

- `Service::contract_at(identity)`：只替换根接口身份，方法 Shape 不变
- `ServiceClient::new_at(object, context, identity)`：按该身份校验完整指纹
- `Rc<Service>::export_owned(executor, code_owner, identity)`：固定原代码所有者
- `ObjectRef<Interface>`：已知对象参数和返回值，构造时核对完整指纹

窗口 `split` 返回同类窗口对象时，Shape 只引用接口身份，不递归构造整份窗口契约

代码所有者与业务资源所有者不能合并。Desktop 导出的 Buffer／Window／Surface 由 Desktop 代码实现，但每次操作还要通过保存的 `Authority` 核对原内容提供者、绑定和 revision；宏不会代替这些业务检查

## 6. 错误、回执和数据格式

- `Result<T>` 表达对象调用错误，或通过受管子调用完成资源登记后的数据结果
- `Result<TypedEffect<T>>` 同时交付数据与逆操作；输出转换失败也保留 `undo`
- 业务原本使用 `String(JSON Result)` 时，仍返回这个字符串，不把业务失败改成桥接错误
- `ComponentValue` 的 Record／Variant 带名义类型身份，不能在同一个协议版本里替换原来的 JSON 字符串
- 明确为 `Dynamic` 的边界才使用 `Value`，已知对象用 `ObjectRef`，不靠宽泛类型绕过校验

`#[component_method(name = "provider-load")]` 可让 Rust 的 `provider_load` 保留原 wire 名称。重复名称、非法选项、零版本、泛型方法和不支持的 receiver 会报错，不静默略过

## 7. 在真实业务中从哪里看

| 调用链 | 定义与创建 | 调用方 |
|---|---|---|
| Coordinator 与事件流 | `agent/src/components/coordinator.rs` 的具名服务与安装函数 | 同文件对外 Client 门面、`tui/src/components/bridge.rs` |
| 模型与观察者 | `agent/src/components/model.rs` | 模型请求及上下文压缩使用的受管模型客户端 |
| Provider／Adapter | `agent/src/components/adapter.rs` | `agent/src/components/providers.rs`、app 的候选预检 |
| 组件管理命令 | `app/src/components/service.rs`、`commands.rs` | 管理命令通过 `ManagerServiceClient` 调用 |
| Desktop 子能力 | `tui/src/components/desktop_service.rs`、`buffer.rs`、`window.rs`、`surface.rs` | `tui/tests/typed_interfaces.rs` 的外部 Rust 调用 |
| Action／Command | `tui/src/components/action_registry.rs`、`command_registry.rs` | 统一动作派发及默认命令组件 |
| 内容与主题 | `content.rs`、`appearance.rs`、`theme_provider.rs` | 后台内容准备与独立主题刷新 |

TUI 重导出公开的 `DesktopClient`、`BufferClient`、`WindowClient`、`SurfaceClient` 及对应接口类型；不重导出受限 Control 能力。客户端类型存在不等于持有对象或获授调用权限

## 8. 手写协议仍适用的边界

业务固定接口不再维护平行的手写 `Contract`、字符串分派和客户端。下面几类仍需要动态协议操作：

- `compat` 的 Kernel、`bind_native` 等底座：从运行时目录处理任意业务契约
- `host::language` 与 `compat::language::bind_value` 的通用代理：转发事先未知的方法和对象，同时保留代码租约与原签发者
- `compat-native`、Lua 代理及语言运行时的 ABI 编解码：处理外部模块提供的任意契约
- app 清单配置的可选入口：方法名与参数接口由清单在运行时决定
- 一次性工厂、逆操作和 Run 启动的 `Endpoint`：它们是生命周期调用，不是重复的对象接口
- 测试里的旧手写契约与恶意对象：用于独立核对指纹和拒绝行为

语言 Backend 的固定 `describe/prepare` 与工厂 `instantiate` 本身也使用生成契约和客户端；保留的是它们周围真正的通用转发层
