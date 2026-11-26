# Agent 结构化组件协议（2026）

组件内部传递 `ComponentValue`，不把固定结构藏在 JSON 字符串里。Rust 公开业务类型通过显式 wire DTO 字段映射导出；现有配置、HTTP/SSE、Journal JSONL 与授权正则所匹配的原参数 JSON 语义保持独立

## 方法与接口

下表省略统一的外层 `composition_compat::Result`。内层 `Result<T, Error>` 是业务结果；对象失活、错契约、错字段及能力解码失败属于外层桥接错误

| 接口 | 方法输入 | 输出 |
|---|---|---|
| `agent.model_<别名十六进制>/v2` | `generate(ModelRequest, ModelObserver)` | `Result<(), Error>` |
| 同上、`api.model_client/v2` | `tokens(TokenInput)` | `u64` |
| `agent.model_observer/v2` | `push(ModelEvent)`、`cancelled()` | `Result<(), Error>`、`() ` |
| `api.adapter_<API type十六进制>/v2` | `describe()`、`open(OpenRequest)` | `Descriptor`、`Result<ObjectRef<ApiModelService>, Error>` |
| `agent.tool_<工具名十六进制>_<代次>/v2` | `execute(Invocation, ToolObserver)` | `Result<Data, Error>` |
| `agent.tool_observer/v2` | `authorize()`、`progress(String)`、`cancelled()` | `Result<(), Error>`、`() `、`() ` |
| `agent.tools/v2` | `snapshot()`、`register(ToolSpec)` | `Vec<ToolSpec>`、`Result<(), Error>` |
| `agent.model_budget/v2` | `acquire(String, ModelObserver)` | `Result<(), Error>` |
| `agent.context/v2` | `project(Projection)`、`compress(Compression, CancellationService)` | `Result<Projected, Error>`（消息、tokens与冻结指令来源）、`Result<Option<Summary>, Error>` |
| `agent.coordinator/v2` | `command(Command)`、`snapshot()`、`subscribe()` | `Result<Id, Error>`、`Result<Snapshot, Error>`、`ObjectRef<EventStream>` |
| `agent.events/v2` | `next()`、`close()` | `Result<Event, Error>`、`() ` |
| `agent.policy/v2` | `authorize(Request)` | `Result<AuthorizationReply, Error>` |
| `agent.answer/v2` | `wait(CancellationService)` | `Result<Answer, Error>` |
| `agent.journal/v2` | `append(Snapshot)` | `Result<(), Error>` |
| `agent.workspace/v2` | `acquire(PathValue, CancellationService)` | `Result<(), Error>` |
| 同上 | `resolve(PathValue, String, bool)` | `Result<PathValue, Error>` |
| 同上 | `complete(PathValue, String)`、`create(PathValue, PathValue)` | `Result<Option<String>, Error>`、`Result<(), Error>` |

`generate` 的原生实现、目录注册、配额、锁和订阅在提供者侧保留 `TypedEffect`；生成客户端返回解码后的业务值，回执仍由调用作用域管理。输出解码失败也不得丢弃逆操作。`api.model_client/v2` 的 `generate` 与普通模型完全同形

动态 Adapter 可以通过 `contract(name, version)` 宣告自身主版本；结构化契约至少从新主版本开始，内置实现为 2。Provider 与 ComponentTarget::Adapter 的缺省版本为 2。语言 Backend 版本和未改变 Shape 的 `agent.cancellation/v1` 不随业务接口升级

`agent.answer_value/v1` 明确区分 `User {text}`、`Approval {allowed}` 与 `PreparedLua`。Question正文原样保留，不解析JSON或把 `allow` 认作批准；准备失败通过业务 `Error` 传递。`AuthorizationReply::Pending` 只等待准备，`Wait` 只等待人工授权，`Question` 只等待用户正文。工具注册复核取消、lease与代次，并在Journal确认后才交付 `PreparedLua`；最终面向模型的工具输出才转换为JSON

## 固定 DTO 与开放字段

固定类型使用稳定身份，例如 `agent.command/v3`、`agent.snapshot/v2`、
`agent.error/v2`、`agent.model_request/v2`。DTO版本与调用接口主版本独立，
不能用Rust模块路径充当身份。字段和变体精确匹配，未知或缺失字段、
错误身份及未知分支直接拒绝

模型请求v2增加可空cache_key，模型事件v2增加UsageDetails(ModelUsage)，
请求记录v2增加可空usage。ModelUsage/v1的input为含缓存的总输入，
output为输出，cache_read/cache_write为可空指标；无指标不能伪造零命中。
旧DTO不作内部转换，原生组件须重编译；Journal缺失usage按None恢复

`agent.recovery_state/v2`增加物化候选和单调代次；
`agent.context_projected/v2`返回可空`materialization`。
`agent.command/v3`包含可信用户的FlushContext与SetDefaultModel；
`agent.snapshot/v2`包含当前默认来源与requested/resolved/reason选择记录；
`agent.error/v2`明确表达NoAvailableModel。原生模块须使用同版契约重编译，
这些可信管理入口不向模型工具开放。
物化中的来源坐标、规则/工具/可见性签名和`MaterializationReason`均为
结构化协议字段，不使用日志文本推导状态。ContextBuilt的候选提交仍须
通过Coordinator的revision、lease、取消和持久化约束

错误分支保留 `Conflict.expected/actual`、`ModelTimeout.phase/timeout_ms`、`ModelHttp.status/message/retry_after_ms`、`CommandFailed.code/stdout/stderr/truncated`、`PartialEffects.message` 等完整字段。模型事件保留 `End.finish.reason/raw_reason`；异常终态与取消不会被转为成功

业务类型中的开放 JSON 通过 `Data::from_json` / `Data::into_json` 显式转换，wire 字段是无能力的 `Data`，不经过 `to_value/from_value` 或文本中转。包括：工具参数与结果、Schema、Provider options、Model parameters、执行记录中的原始参数与结果。Map 内容不能伪造 Record、Variant、Object 或 Handle。原生 JSON 工具收到不可表示的 Bytes 时明确失败，不自行编码成数组或 base64

名义枚举的单字段载荷使用有含义的字段名，例如 `ModelEvent::Text` 的 `{text}`、`Call` 的 `{call}`、`End` 的 `{finish}`，错误文本使用 `{message}`。`TokenInput` 为 `Text {text}`、`Messages {messages}` 或 `Tools {tools}`；模型计数接口不接收消息列表 JSON 文本。原生 tokenizer 边缘仍可依据供应商 JSON 表示估算字节预算

快照及授权策略的 `BTreeMap<Id, T>` 使用有类型键的 `(key, value)` entry 列表，拒绝重复键，不把 ID 转成十进制字符串。角色表同样使用 entry 列表。键保持精确 u64，包括 `u64::MAX`

## 路径

`agent.path/v1` 是带平台标记的名义枚举：

- `Unix { bytes: Bytes }`：原始 OsString 字节，wire 为 Bytes
- `Windows { units: Vec<u16> }`：原始 UTF-16 单元，保留未配对代理项

只在对应操作系统还原 PathBuf。收到外平台表示返回明确的桥接 `ValueType("path for current operating system")`，不按本机分隔符解释外平台路径。没有隐式 `to_string_lossy`。路径补全的公开结果仍是文本，目录项无法无损表示为 UTF-8 时返回 `InvalidOutput`；实际文件解析与锁身份不受文本补全限制

`protocol::tests` 穷举 Windows wire 的全部 u16 码元；Linux 运行此项只验证载荷，不验证 Windows 的 OsString 转换。`cfg(unix)` 检查原始字节和外平台拒绝；`cfg(windows)` 才检查真实 `from_wide/encode_wide` 往返（包括未配对代理项、代理对、NUL 和空值）及 Unix 表示拒绝。在 Windows 主机运行 `cargo test -p next_agent --lib protocol::tests` 才是该转换的运行时证据

## Lua 模型与回调

Lua 通用代理直接接收 Record/Variant。下例发出模型事件并返回业务成功，不调用 JSON 辅助函数：

```lua
local request, observer = args[1], args[2]
assert(request.output_limit.case == 'some')
observer:push(ctx:variant('agent.model_event/v2', 'Text', {
  text = '实际模型回复'
}))
observer:push(ctx:variant('agent.model_event/v2', 'Finished', {}))
return ctx:variant('Result', 'ok', nil)
```

`Option` 使用 `some` / `none`；不能拿 `nil` 代替字段而使字段消失。精确无符号整数使用 `ctx:integer(text, false)`；空 List 必须保留列表标记，空 Map 不转成 List。Adapter 的 describe 返回 `ctx:record('agent.adapter_descriptor/v1', fields)`，open 返回 `Result.ok` 中的 `api.model_client/v2` 对象

agent 纯转换工具的调用级 IO 为 `tool.input/v2` / `tool.output/v2`，传递 Data，不授予其他服务。模型/工具观察者、回答对象及回调仍归原调用者作用域；调用完成显式取消观察等待并撤销发送权，不依赖 Lua GC

## 生命周期与验证

Provider 首事件仍是不可重放边界。尝试结束先唤醒取消观察者、等待实际生成任务收尾并清理 Scope，再释放 Provider 配额；只有未发布事件的可重试错误才进入退避。实时授权、锁后再授权、Run lease、注册代次、caller、代码 owner 与原签发者不因 DTO 转换改变

运行 `cargo test -p next_agent` 与 `cargo clippy -p next_agent --all-targets -- -D warnings`。测试包括公开 v2 客户端、真实 Lua Record/Variant 往返、本地 HTTP/SSE、等待配额/退避/活跃响应取消、授权撤销、慢 Journal、错误完整字段、旧 JSON 拒绝与路径无损转换，不访问付费模型
