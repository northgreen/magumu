# composition_lua

`composition_compat` 的嵌入式 **LuaJIT** 后端，mlua 启用 `luajit`、`vendored` 和 `async`。LuaJIT 随工作区从源码构建，不启动外部 Lua 进程，需要可用的本机 C 编译工具链

## 运行 Rust/Lua 协作

```sh
cargo run -p core --example lua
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

这是带类型的 Rust 定义 API，仅接收结构化的 Rust `Definition`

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
- `ctx:describe(interface)`：发现已注册对象接口的完整结构化契约，保留版本及 Shape 名义分支
- `ctx:require(interface)`：取得已声明依赖中的对象服务，返回通用对象代理
- `ctx:object(contract, methods)`：用结构化契约创建自描述对象，方法接收参数列表和调用者 Context；契约可由 `ctx:describe` 获取，不接受 JSON 字符串
- `ctx:provide_object(object)`：在该对象的接口身份上发布服务，仍要求声明 provide
- `ctx:describe_object(object)`：查看任意对象能力的契约
- `ctx:record(type_name, fields)`、`ctx:variant(type_name, case, payload)`：构造有名义类型的值
- `ctx:integer(decimal_string, signed)`：从十进制文本构造精确 i64/u64，不经过 Lua 浮点数
- `ctx:view()`、`ctx:isolate(view, interface)`：取得当前解析视图或派生独立域
- `ctx:spawn(name, source, inject, provide, optional_view)`：创建受当前组件管理的Lua子组件；有界后端将执行预算传给子组件
- `ctx:retire(child)`：退役自己的子组件，不能操作其他组件的实例
- `ctx:continue(function)`：构造下一激活步骤；下一函数接收 `(argument, context)` 并按服务函数规则返回值和逆操作

激活函数可返回 `(inverse, continuation)`。
后续每步通过 `ctx:continue(next)` 返回下一阶段，或返回Null完成。
每步资源先记账，退役时按相反顺序清理。
可用的通用Kernel对象还提供任务、流和原生元数据View能力，
见 [内核对象](../compat/README.md#原生策略与内核对象)

### 通用对象代理

```lua
return function(ctx)
    local native = ctx:require("demo.unknown/v1")
    local guest = ctx:object(ctx:describe("demo.unknown/v1"), {
        echo = function(args, caller)
            return native:echo(args[1])
        end
    })
    -- 把新对象作为返回值传给其他组件，无需业务类型专用 UserData
    ctx:provide("demo.factory/v1", function() return guest end)
end
```

示例要求依赖 `demo.unknown/v1`、提供 `demo.factory/v1`，且宿主已声明这两个接口。`ctx:provide_object` 适用于发布独立服务，不能在同一个未隔离服务槽里同时插入两个提供者

对象方法查找、参数和返回值根据契约校验。缓存对象代理在异步调用中使用当前调用者的记账作用域，创建者身份单独用于旧代次检查；不会把消费者资源记到代理创建者名下。脚本方法通过第二个返回值携带逆操作，与普通 Endpoint 一致

服务和回调函数接收 `(argument, caller_context)`，返回 `(output, optional_undo_function)`。逆操作接收清理 Context。作为值传递的 Lua 函数转换为不透明可调用句柄，不序列化或泄漏裸指针

每个导出 Lua 函数记录创建自己的激活，执行时钉住所属实例。保留句柄不会让旧激活永远存活；所属实例卸载或替换后，调用返回 `StaleActivation`，即使调用者拥有新的有效 Context 也如此

上述方法通过 mlua 异步支持与 Lua 协程协作。普通 Lua 函数可以直接调用，等待宿主时内部让出执行

宿主错误穿过回调栈时保留兼容层或内核的类型化错误；Lua 语言错误保留原始消息。后续 Lua 代码失败时，已成功宿主子副作用仍会回滚

## 转换规则

- nil → Null；布尔值、UTF-8 字符串和有限数值直接映射
- 宿主 Null 使用不透明 userdata 哨兵，避免嵌套列表或映射被 Lua nil 空洞吞掉
- 宿主有符号整数在 ±(2^53−1) 内直接映射 Lua 数值，超出范围和所有无符号整数使用不透明精确整数 userdata，支持 tostring 与原值往返，不隐式降为双精度
- Record/Variant 使用携带类型标签的表往返，字段及分支由调用契约校验；Object 使用统一代理，支持冒号方法调用，不为每个业务对象注册 userdata 类型
- 宿主字节缓冲用不透明 userdata 精确往返；非 UTF-8 Lua 字符串转换为 Bytes
- 非空稠密数组表转换为 List；空表或普通字符串键表转换为 Map
- 宿主列表携带私有列表标签，确保空 List 往返不变
- 拒绝稀疏或混合表、非字符串映射键、循环或过深值、非有限浮点数，以及不支持的 userdata 或线程
- 转换嵌套深度上限为 64；不透明句柄保留可调用身份

操作返回逆操作但输出不合法时，先在内核记账中保留逆操作，再报告转换错误。清理错误保持 Faulted，阻止执行器宣称干净关闭

## 信任边界

普通 `LuaJit` 执行可信嵌入代码；沙箱、指令预算和原生故障隔离均不在其保证范围。无限循环会阻塞所属线程。可用标准库仅提供基础语言能力，不构成权限边界，外部写入仍需业务补偿

可选 `BoundedLuaJit` 配置关闭 JIT，设置 16 MiB 内存上限，
移除 IO、OS、package、debug、JIT 全局项，并为 mlua 创建的协程安装全局指令计数 hook。
指令和墙钟时间限制覆盖一个新状态的生命周期。
agent 工具宿主每次调用都创建新状态，测试实际验证 LuaJIT 循环可中断。
合作式限制无法隔离恶意原生代码或中断任意阻塞 C 函数。
普通 LuaJit 保留完整可信组件语义

公开接口使用有所有权的值和句柄，不会自动跨语言传递任意 FFI 结构或裸 Rust 对象。新增语言应在独立包中实现相同 Backend 契约
