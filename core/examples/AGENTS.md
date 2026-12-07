# 示例应用

`core` 包的可执行示例，通过库名 `composition_core` 使用公开 API；示例依赖列入 dev-dependencies

`example.rs` 展示带类型服务操作、可逆监听器注册、选择性退役、提供者修订和显式关闭。只使用内核公开 API，保持示例自包含，不依赖网络或数据库

在根目录执行 `cargo run -p core --example example`。应用必须断言真实回调数量、退役 A 后 B 的激活代次不变、替换提供者后 B 的代次改变，以及关闭后监听器归零

共享版本和依赖写入根 Cargo.toml，不添加成员级 Cargo.lock

`components.rs` 用同一组 Echo/Greeter 接口分别展示手动和声明式装配。
`run_manual` 显式使用 provide/provide_with、依赖解析与具名创建工厂；
`run_declarative` 使用 derive(Component)、inject/input 与 install。
两段独立 Application，共用类型化调用、依赖替换与关闭验证。
运行 `cargo run -p core --example components`，自动测试使用
`cargo test -p core --example components`。
必须断言真实回复、替换后新回复以及端点归零；旧对象换代测试使用活跃的新
Scope 并明确检查 StaleActivation，不能只对已关闭 Scope 调用来证明失效。
跨服务调用使用注入 caller 和生成客户端 in_context，保留资源记账身份。
保持接口/实现、手动装配、声明式装配、共同调用验证的分段顺序，避免为消除
少量对照代码而引入隐藏装配过程的策略抽象。只使用公开 API

`dual_components.rs` 是独立双部署示例，不修改 components.rs 的手动/
声明式对照。业务唯一来源是 dual-components；builtin 静态 install，ffi
通过 native feature 使用 NativeLibrary 和 prepare_component_module。
两者共用无部署分支的 EchoClient 消费者，验证回调/对象/异步/多接口/子图/
回执及关闭归零。dual_components/manifest.rs 从正式 PreparedComponent 的
AssemblyDefinition 和 inputs 生成 Manager native assembly 清单，使用实际
绝对动态库路径；不能手抄契约或用 JSON 伪造对象能力

`lua.rs` 是 Rust/LuaJIT 协作示例，脚本位于 `lua/`。运行 `cargo run -p core --example lua`。在一个 LocalSet 中使用 Runtime::new_local 和兼容层 LocalExecutor；原生回调捕获 Rc 并断言所属线程。保留嵌入式 LuaJIT 的 `jit.version` 断言及关闭后资源归零检查。Rust 监听器示例入口为 `example.rs`
