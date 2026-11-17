# 嵌入式 LuaJIT 后端

包名 `composition_lua`；mlua 启用 luajit、vendored、async，明确不启用 send

- `src/lib.rs`：LuaJit Backend、每次激活的新状态、Lua Context userdata
- `src/value.rs`：有界值转换、可调用句柄和本地逆操作
- `tests/lifecycle.rs`：语法与定义错误、激活失败回滚、输出转换失败仍保留逆操作、清理 Faulted 钉住依赖、修订使用新解释器、过期上下文、名义接口校验及数值和容器往返

Lua 代码块返回激活函数。服务函数接收 `(argument, caller_context)`，返回 `(output, optional_inverse)`；逆操作接收 cleanup_context。不得用旧激活 Context 代替传入的清理 Context

不启用 mlua send，不把解释器移到工作线程。所有解释器访问都在兼容层 LocalExecutor 的 LocalSet 中执行。宿主错误穿过 Lua 回调栈时必须保留

输出转换不能丢弃返回的逆操作。使用含失败结果且保留逆操作的 Effect，让内核在调用者看到错误前完成登记

后端不是沙箱或抢占式调度器。准确说明数值精度及 nil、容器处理。共享依赖和原生 LuaJIT 解析结果放在根 Cargo.toml、Cargo.lock

验证：`cargo test -p composition_lua`、`cargo run -p example --bin lua` 及工作区严格 Clippy

BoundedLuaJit 是独立的可信工具配置：关闭 JIT、限制内存、移除危险全局项，由 mlua 异步协程继承全局指令 hook。不得把 set_global_hook 改成 set_hook，后者只作用于当前 Lua 线程。保留 coroutine 库，因为 mlua 异步机制依赖它。长生命周期组件不会自动续期每状态的时限或计数
