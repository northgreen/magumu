# composition_lua

`composition_compat` 的嵌入式 **LuaJIT** 后端，mlua 启用 `luajit`、`vendored` 和 `async`。LuaJIT 随工作区从源码构建，不启动外部 Lua 进程，需要可用的本机 C 编译工具链

## 运行 Rust/Lua 协作

```sh
cargo run -p example --bin lua
```

示例在一个 LocalSet 所属线程中执行：

- Rust 提供日志和事件注册表
- Lua 提供会回调 Rust 的问候服务
- Lua A 和 Rust B 向 Rust 事件服务注册回调
- 退役 Lua A 只移除自己的订阅，B 保持第 1 代
- 替换 Lua 问候服务后，B 在第 2 代重新激活
- 关闭后监听器和执行器端点均归零

回归测试在多线程 Tokio 运行时中断言回调仍留在 LocalSet 所属线程，解释器不会移到工作线程

## 运行时注册代码

创建共享 Interfaces，声明版本化契约，创建 Loader，再注册 LuaJit 后端：

```rust,ignore
loader.backend("luajit", composition_lua::LuaJit)?;
let component = loader.load(Definition {
    name: "greeter".into(),
    backend: "luajit".into(),
    source: source_from_agent,
    inject: vec![],
    provide: vec!["demo.greeter/v1".into()],
})?;
runtime.insert(component, View::default()).await?;
```

这是带类型的 Rust 定义 API，不是 JSON 配置解析器

代码块必须返回激活函数：

```lua
return function(ctx)
    ctx:provide("demo.greeter/v1", function(name, caller)
        return "你好，" .. name
    end)
    return function(cleanup)
        -- 可选逆操作；调用依赖时使用这个清理 Context
    end
end
```

加载时只编译语法，不执行脚本顶层代码。每次激活在全新的 LuaJIT 状态中执行源码，不会在提供者修订或依赖重新激活时悄悄复用状态

## 脚本 API

- `ctx:call(interface, value)`：调用已声明服务
- `ctx:provide(interface, function)`：发布 provide 中声明的端点
- `ctx:invoke(handle, value)`：调用显式传入的可调用能力
- `ctx:epoch()`：返回激活代次

服务和回调函数接收 `(argument, caller_context)`，返回 `(output, optional_undo_function)`。逆操作接收清理 Context。作为值传递的 Lua 函数转换为不透明可调用句柄，不序列化，也不泄漏裸指针

每个导出 Lua 函数记录创建自己的激活，执行时钉住所属实例。保留句柄不会让旧激活永远存活；所属实例卸载或替换后，调用返回 `StaleActivation`，即使调用者拥有新的有效 Context 也如此

上述方法通过 mlua 异步支持与 Lua 协程协作。普通 Lua 函数可以直接调用，等待宿主时内部让出执行

宿主错误穿过回调栈时保留兼容层或内核的类型化错误；Lua 语言错误保留原始消息。后续 Lua 代码失败时，已成功宿主子副作用仍会回滚

## 转换规则

- nil → Null；布尔值、UTF-8 字符串和有限数值直接映射
- 宿主 Null 使用不透明 userdata 哨兵，避免嵌套列表或映射被 Lua nil 空洞吞掉
- 宿主整数超出 ±(2^53−1) 时，在 LuaJIT 双精度转换前拒绝，不静默截断
- 宿主字节缓冲用不透明 userdata 精确往返；非 UTF-8 Lua 字符串转换为 Bytes
- 非空稠密数组表转换为 List；空表或普通字符串键表转换为 Map
- 宿主列表携带私有列表标签，确保空 List 往返不变
- 拒绝稀疏或混合表、非字符串映射键、循环或过深值、非有限浮点数，以及不支持的 userdata 或线程
- 转换嵌套深度上限为 64；不透明句柄保留可调用身份

操作返回逆操作但输出不合法时，先在内核记账中保留逆操作，再报告转换错误。清理错误保持 Faulted，阻止执行器宣称干净关闭

## 信任边界

普通 `LuaJit` 执行可信嵌入代码，不是沙箱，不限制指令预算，也不隔离原生故障；无限循环会阻塞所属线程。可用标准库不是权限边界，外部写入仍需业务补偿

可选 `BoundedLuaJit` 配置关闭 JIT，设置 16 MiB 内存上限，移除 IO、OS、package、debug、JIT 全局项，并为 mlua 创建的协程安装全局指令计数 hook。指令和墙钟时间限制覆盖一个新状态的生命周期。agent 工具宿主每次调用都创建新状态，测试实际验证 LuaJIT 循环可中断。合作式限制不能隔离恶意原生代码，也不能中断任意阻塞 C 函数。普通 LuaJit 保留完整可信组件语义

公开接口使用有所有权的值和句柄，不会自动跨语言传递任意 FFI 结构或裸 Rust 对象。新增语言应在独立包中实现相同 Backend 契约
