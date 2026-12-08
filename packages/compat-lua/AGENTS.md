# 嵌入式 LuaJIT 后端

包名 `composition_lua`；mlua 启用 luajit、vendored、async，明确不启用 send

- `src/lib.rs`：LuaJit Backend、每次激活的新状态、Lua Context userdata
- `src/value.rs`：有界值转换、可调用句柄和本地逆操作
- `src/object.rs`：通用动态对象代理，方法按Contract发现，不注册业务对象专属userdata
- `src/portable.rs`和portable/：独立语言模块的稳定ABI后端；prepare只语法编译，instantiate建VM，Lua方法通过模块Host回调访问显式Kernel。数据转换保留null/空列表/名义标签/整数；禁止搬运GuestContext或解释器指针跨ABI
- portable/backend.rs以native_interface导出LanguageBackend/v2；
  Description/Prepare直接使用稳定ComponentValue DTO，
  Factory保留language_factory/v2对象身份，Instantiate记录显式携带kernel能力。
  Prepare不执行源码顶层，编译器内存受请求限制。旧Backend须重编译，
  不接受JSON封包回退；Kernel描述/定义同样直接使用结构化反射值
- 外置工厂激活函数接收(ctx, inputs)，inputs与Prepare.options分离，
  可含明确委托的Object能力。激活可返回Object列表，完整装配器统一检查声明集合后发布；
  普通compiled.component不代替该发布检查。列表元素必须全部自描述Object，
  Continue仍由core逐阶段调度

portable的VM释放callback先以Kernel.defer登记，用户逆操作随后登记，
LIFO确保用户清理完成后再拆对象表/宿主能力/解释器。
调用完成GC释放临时observer，返回结果携带的Host能力须保留到宿主解码。
回调Host通道来自每VM的poll作用域，Kernel目录来自代码owner；
作用域在Pending/退出/取消/panic时恢复原通道，既不跨await持有借用，
也不使用会注册线程析构器的Bridge任务局部。嵌套及交错调用只在实际poll期间生效。
模块内部对象方法仍走宿主Kernel.invoke_object以保留undo。
故障保留原生Session，不能在失败inverse后强制forget_guest
- `tests/lifecycle.rs`：语法与定义错误、激活失败回滚、输出转换失败仍保留逆操作、清理 Faulted 钉住依赖、修订使用新解释器、过期上下文、名义接口校验及数值和容器往返

Lua 代码块返回激活函数。服务函数接收 `(argument, caller_context)`，返回 `(output, optional_inverse)`；逆操作接收 cleanup_context。不得用旧激活 Context 代替传入的清理 Context

激活还可直接返回自描述Object，供宿主发布未知接口；此形式不能同时返回continuation。每个导出回调保留调用方资源记账，但使用代码owner的接口目录；tests/restricted.rs验证有权调用者不能把私有目录泄露给受限Lua回调

不启用 mlua send，也不把解释器移到工作线程。所有解释器访问都在兼容层 LocalExecutor 的 LocalSet 中执行。宿主错误穿过 Lua 回调栈时必须保留

输出转换不能丢弃返回的逆操作。使用含失败结果且保留逆操作的 Effect，让内核在调用者看到错误前完成登记

LuaContext分别保存调用者context和代码所属owner。导出的函数/对象绑定owner代次；
ACTIVE_CALL任务局部作用域携带本次调用者，在缓存代理调用中决定副作用记账对象，
不使用可被并发协程覆盖的全局变量。逆操作也进入清理调用作用域。
新回调必须归属于执行它的 Lua 激活，不能归属于消费者

精确整数使用userdata传递超出双精度范围的i64及全部u64；
支持tostring和回传，不隐式转换算术。
Record/Variant标签在值转换时保留，结构和名义身份由Contract校验。
ctx:integer/record/variant允许脚本主动构造值；
对象契约直接以结构化值解码并validate后创建端点，不接受JSON字符串

后端不提供沙箱隔离或抢占式调度。准确说明数值精度及 nil、容器处理。共享依赖和原生 LuaJIT 解析结果放在根 Cargo.toml、Cargo.lock

验证：`cargo test -p composition_lua`、`cargo run -p core --example lua` 及工作区严格 Clippy

BoundedLuaJit 是独立的可信工具配置：关闭 JIT、限制内存、移除危险全局项，
由 mlua 异步协程继承全局指令 hook。不得把 set_global_hook 改成 set_hook，
后者只作用于当前 Lua 线程。保留 coroutine 库，因为 mlua 异步机制依赖它。
长生命周期组件不会自动续期每状态的时限或计数

激活函数支持返回inverse及continuation；后续阶段使用ctx:continue构造标准
composition.activation分支，由兼容层返回内核Step::Continue。
测试必须验证阶段顺序和逆操作LIFO。ctx:spawn继承当前有界后端预算，
不能通过创建无界LuaJit绕过限制；子组件依赖仍由内核归属/继承规则检查
