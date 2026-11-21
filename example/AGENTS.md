# 示例应用

独立可执行工作区成员，包名 `example`，通过库名 `composition_core` 依赖 `core` 包

`src/main.rs` 展示带类型服务操作、可逆监听器注册、选择性退役、提供者修订和显式关闭。只使用内核公开 API，保持示例自包含，不依赖网络或数据库

在根目录执行 `cargo run -p example`。应用必须断言真实回调数量、退役 A 后 B 的激活代次不变、替换提供者后 B 的代次改变，以及关闭后监听器归零

共享版本和依赖写入根 Cargo.toml，不添加成员级 Cargo.lock

src/bin/components.rs使用component_interface、derive(Component)与composition_host公开API，串联Echo与依赖它的Greeter，展示inject一次声明依赖、input传入prefix、install创建/装配及类型化调用。运行cargo run -p example --bin components；必须实际断言返回值、显式关闭调用Scope和Application，并检查执行器端点归零。跨服务调用使用注入caller和生成客户端in_context，不误用装配者的资源身份

`src/bin/lua.rs` 是 Rust/LuaJIT 协作示例，脚本位于 `lua/`。运行 `cargo run -p example --bin lua`。在一个 LocalSet 中使用 Runtime::new_local 和兼容层 LocalExecutor；原生回调捕获 Rc 并断言所属线程。保留嵌入式 LuaJIT 的 `jit.version` 断言及关闭后资源归零检查。原 Rust 示例保持为默认二进制
