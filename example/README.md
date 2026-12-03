# example

通过工作区路径依赖使用 `composition_core` 的可执行 Rust 示例

在仓库根目录运行：

```sh
cargo run -p example
```

执行流程：

1. 创建内存事件注册表的服务提供者
2. 加载使用者 A 和 B，各自通过带类型操作注册回调
3. 分发事件给两个回调
4. 退役 A，确认 B 无需重新激活仍能接收事件
5. 替换提供者，确认 B 针对新绑定重新激活
6. 关闭运行时，确认监听器归零

输出含义：移除 A 后剩余 1 个真实监听器，B 的激活代次仍为 1；替换提供者后 B 进入第 2 代；关闭后监听器为 0

程序使用断言检查回调数量和激活身份。完整服务、操作、激活与运行时装配见 [`src/main.rs`](src/main.rs)，API 契约见[内核指南](../core/README.md)

## 声明接口并装配组件

```sh
cargo run -p example --bin components
```

[`src/bin/components.rs`](src/bin/components.rs) 依次运行两种装配方式，
共用同一组业务接口，但使用独立的应用，不会重复注册同名服务：

```text
Echo 提供 demo.echo/v1
Greeter 依赖 demo.echo/v1，提供 demo.greeter/v1
调用方依赖 demo.greeter/v1，通过 GreeterClient 发起问候
```

### 方式一：手动装配

先看 `run_manual` 和两个 `create_*_manually` 函数：

1. `provide(Echo::contract(), factory)` 安装无依赖的 Echo
2. `provide_with` 显式声明 Greeter 契约、Echo 依赖与创建工厂
3. 工厂执行 `require_object`、构造 EchoClient，再创建和导出 Greeter

这里接口仍由 `component_interface` 生成，不需要手写方法字符串分派。
类型上的 `derive(Component)` 不会自动执行；这一段没有调用生成的装配工厂

### 方式二：声明式装配

再看 `run_declarative`，与手动方式逐项对照：

| 装配步骤 | 手动方式 | 声明式方式 |
| --- | --- | --- |
| 声明 Echo 依赖 | `provide_with` 的依赖数组 | `#[inject] echo: EchoClient` |
| 解析依赖、构造客户端 | `require_object` 和 `EchoClient::new` | 宏生成 |
| 传入普通配置 | 工厂参数中的 `prefix` | `#[input]` 与生成的 Inputs |
| 创建实现并导出 | `Rc::new(...).export(...)` | 宏生成 |
| 安装组件 | `provide` / `provide_with` | `install::<Greeter>(GreeterInputs { ... })` |

`component_interface` 负责接口，`Component` 负责装配，
`Application` / core 负责挂载与生命周期。声明类型本身不会启动组件。
依赖通过接口解析，不是把 Echo 实现指针作为普通配置传入 Greeter

### 两种方式共用的行为验证

两段都实际调用并断言 `你好，世界`，随后退役 Echo、安装带新前缀的版本，
等待 Greeter 重新绑定，并断言新回复为 `回声2:你好，世界`。
检查旧对象时使用仍活跃的新调用 Scope，明确验证 `StaleActivation`，
不把“旧 Scope 已关闭”当作对象换代的证据。
最后关闭 Scope 和 Application，确认执行器端点归零

从源码上往下阅读：接口与字段 → 手动装配 → 声明式装配 → 公共调用与验证。
跨服务调用使用 `in_context(caller)` 保留实际调用者的资源身份。
程序只使用公开 API，不需要网络或用户配置。两种场景各有自动测试：

```sh
cargo test -p example --bin components
```

## 同一业务内置／原生模块双部署

```sh
cargo run -p example --bin dual_components -- builtin
cargo build -p composition_dual_components --example composition_dual_components_module
cargo run -p example --features native --bin dual_components -- \
  ffi "${CARGO_TARGET_DIR:-$PWD/target}/debug/examples/libcomposition_dual_components_module.so"
cargo run -p example --bin dual_components -- manifest \
  "${CARGO_TARGET_DIR:-$PWD/target}/debug/examples/libcomposition_dual_components_module.so" \
  /tmp/dual-components.json
```

独立入口 [`dual_components.rs`](src/bin/dual_components.rs) 复用正式共享业务
crate，两种部署共用同一个 `EchoClient` 消费者。Echo 依赖 Greeter，覆盖异步、
回调、返回对象、多接口、子图与逆操作清理。`manifest` 从同源工厂生成包含
完整声明与输入的 Manager 清单，随后可在 TUI 中执行
`/component load /tmp/dual-components.json`。原 components 手动／声明式对照
保持独立，完整指南见[共享双部署组件](../dual-components/README.md)

## Rust 与嵌入式 LuaJIT 同线程协作

```sh
cargo run -p example --bin lua
```

[`src/bin/lua.rs`](src/bin/lua.rs) 注册 Rust 日志与事件服务，再通过语言无关的 Loader 在运行时加载 [`lua/greeter.lua`](lua/greeter.lua) 和 [`lua/listener.lua`](lua/listener.lua)。Rust 调用 Lua 问候函数，Lua 调用 Rust 日志，Rust 与 Lua 监听器共享事件服务

示例断言精确的线程身份、选择性 Lua 监听器移除（Rust B 保持第 1 代）、Lua 提供者替换（B 进入第 2 代），以及关闭后监听器与端点归零。入口使用单线程 Tokio；自动回归还在多线程运行时中验证 LocalSet 线程约束

运行前请备好本机 C 编译工具链；构建方式、脚本 API 和转换规则见
[Lua 后端指南](../compat-lua/README.md)
