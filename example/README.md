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

[`src/bin/components.rs`](src/bin/components.rs) 是从零组装两个服务的完整入口：

1. 用 `component_interface` 声明 Echo 方法，生成契约与 EchoClient
2. 用 `#[derive(Component)]` 声明工厂，`#[input]` 接收普通装配参数
3. 在 Greeter 的 `#[inject]` 字段声明 Echo 依赖及受检客户端
4. 通过 `Application::install` 装配两者，创建只授予 Greeter 的调用 Scope
5. 通过 GreeterClient 实际调用并断言 `你好，世界`
6. 关闭旧 Scope、退役 Echo 并装配新 Echo，等待依赖重新绑定
7. 验证旧客户端失败，用新 Scope 获取新客户端，断言 `回声2:你好，世界`
8. 关闭调用 Scope 和 Application，验证执行器端点归零

接口声明不执行工厂；装配输入不能替代服务能力。跨服务调用使用
`in_context(caller)` 保留实际调用者的资源身份。示例只使用公开 API，
完整源码可直接编译运行，不需要网络或用户配置

## Rust 与嵌入式 LuaJIT 同线程协作

```sh
cargo run -p example --bin lua
```

[`src/bin/lua.rs`](src/bin/lua.rs) 注册 Rust 日志与事件服务，再通过语言无关的 Loader 在运行时加载 [`lua/greeter.lua`](lua/greeter.lua) 和 [`lua/listener.lua`](lua/listener.lua)。Rust 调用 Lua 问候函数，Lua 调用 Rust 日志，Rust 与 Lua 监听器共享事件服务

示例断言精确的线程身份、选择性 Lua 监听器移除（Rust B 保持第 1 代）、Lua 提供者替换（B 进入第 2 代），以及关闭后监听器与端点归零。入口使用单线程 Tokio；自动回归还在多线程运行时中验证 LocalSet 线程约束

LuaJIT 从内置源码构建，需要本机 C 编译工具链，不启动 Lua 可执行程序或独立工作进程。脚本 API 和转换规则见 [Lua 后端指南](../compat-lua/README.md)
