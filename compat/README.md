# composition_compat

为 `composition_core` 提供语言无关的组件契约及线程绑定执行适配器

内核继续负责依赖解析、激活代次、资源记账和卸载顺序；兼容层在 Tokio `LocalSet` 上保存语言工厂、可调用句柄和非 Send 逆操作，无需工作线程、子进程或序列化 RPC

## 执行模型

在同一 LocalSet 中创建 `Runtime::new_local()` 和 `LocalExecutor::new()`。内核使用支持 Send 的代理身份；执行器把真实闭包、解释器对象和逆操作存入 Rc 管理的本地表。不会把解释器对象标记为 Send 或移到 Tokio 工作线程

每次调用在所属线程上合作式调度。脚本等待宿主操作时，分发器仍继续接收调用，因此 Rust → 脚本 → Rust 不会把分发器锁死。阻塞脚本仍会阻塞整个所属线程

## 契约

- `Definition`：有所有权的名称、后端标识、源码、注入接口和提供接口
- `Interfaces`：共享的版本化接口身份注册表；加载定义前先声明 `demo.events/v1` 等名称
- `Backend::load`：编译或加载定义，返回工厂 Endpoint；每次调用工厂创建新的激活
- `Loader::backend`：注册嵌入式解释器、FFI 适配器或其他执行实现
- `Loader::load`：运行时创建普通内核 Component，无需重新构建宿主
- `Loader::native`：通过相同组件契约暴露捕获 Rc 等线程绑定对象的 Rust 工厂
- `GuestContext::call/provide/invoke`：受管服务操作、服务发布和显式回调能力
- `Effect`：成功结果及可选本地逆操作；获取资源后输出转换失败时，`Effect::failed` 保留逆操作
- `TaskHandle`：合作式取消和可重复结果观察；取消等待者不会中止本地任务
- `StreamHandle` / `StreamSender`：有界 Value 流、背压和显式关闭；关闭优先于后续读写

接口版本采用显式名义身份。当前校验注册、重复声明和接口名称是否已知，不实现结构化模式语言。宿主必须与后端约定各接口请求、响应的 Value 契约

## 值与句柄

`Value` 支持 Null、Bool、Integer(i64)、Float(f64)、String、Bytes、List、字符串键 Map 和可调用 Handle。进程内传递有所有权的值与句柄，不传 JSON 字符串或语言对象指针

Endpoint 是引用计数的不透明能力，闭包留在所属执行器表中。最后一个句柄释放时排队回收；在途调用保留闭包直到完成。只能通过 GuestContext 调用 Endpoint，使内核接管已接受的资源获取，并在返回结果前登记逆操作

后端把导出函数绑定到创建它的激活。`GuestContext::pin_installed` 获取内核在途租约，阻止所属实例在调用期间完成卸载。LuaJIT 对每个导出函数采用此方式，在所属代次结束后拒绝保留的旧句柄。原生适配器导出归属于组件的句柄时应遵循同样规则；执行器端点本身是宿主能力，没有隐式组件所有者

服务处理器接收**调用者**的 GuestContext，这是调用者声明能力的显式委托，不代表自动获得提供者依赖。回调调用同样使用发起组件的记账作用域。不要把句柄交给不应持有该能力的使用者

## 清理与取消

本地逆操作接收新的清理 GuestContext，保留接口注册表和原已提交依赖，可以捕获解释器函数和 Rc 资源

取消调用者或等待静止超时，不会丢弃已接受的本地资源获取。输出转换错误在已记录的内核副作用内传递，在错误到达脚本前保留清理责任

关闭顺序必须为：

1. 等待组合运行时 shutdown
2. 等待执行器 close
3. 退出 LocalSet 和外层 Tokio 运行时

存在在途工作、未完成逆操作或清理失败时，`close` 返回 `ResidualEffects`。只有安全关闭后才清空可调用表，不是故障解释器的强制恢复手段。关闭后定义和句柄不可继续使用

宿主与脚本回调必须合作式执行，返回错误时具备失败原子性，或在失败前通过 Context 登记已成功子副作用。任意外部写入、原生崩溃和对外发送不在恢复保证内

## 示例

```sh
cargo run -p example --bin lua
cargo test -p composition_compat
```

参阅 [LuaJIT 后端](../compat-lua/README.md) 和[协作示例](../example/src/bin/lua.rs)
