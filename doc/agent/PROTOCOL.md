# Agent 结构化组件协议（2026）

组件内部传递`ComponentValue`，固定结构由显式wire DTO映射导出。
配置、HTTP/SSE、Journal JSONL及授权正则匹配的原参数JSON保持各自边界。

本文的应用业务 DTO 与接口由 `magumu_orchestration` 持有，声明位于
`orchestration/src/protocol/` 和 `orchestration/src/components/`。
现有 `agent.*` / `api.*` wire 身份及版本沿用公开合同。
最小循环合同由 `magumu_agent` 的 `agent/src/interfaces.rs`、`content.rs`、
`execution.rs`、`facts.rs` 和 `model.rs` 声明；模型/工具领域实现分别归 model/tools-provider。

普通消息使用`Command::SendMessage { agent, text, blocks }`；空闲时创建会话轮次，
活动Run期间进入FIFO插话。Run结束后剩余项保留稳定ID按序转普通轮次。
`agent.command/v9`、`agent.snapshot/v6`、`agent.run/v2` 与
`agent.task/v3` 显式携带新字段；`agent.execution/v1` 保存共享执行事实，
`agent.conversation_turn/v1` 保存会话代次，`agent.execution_subject/v1`
区分 ConversationTurn、Task、Subagent。轮次具有真实 Run、租约和 Journal，
`Snapshot.tasks` 的条目仅来自显式任务入口。普通轮次保存在 `Snapshot.turns`，
内部子域执行保存在 `Snapshot.internal_executions`。

## 显式 Task 预算与完成

`StartTask` 接收 agent、title、acceptance、budget 和 blocks。
`TaskBudget` 的 `max_model_requests`、`max_input_tokens`、
`max_output_tokens`、`max_tool_calls` 为可选正整数；`max_steps` 为 Option，
仅在其为 Some 且请求次数省略时补入默认值。`max_steps=null` 表示持续执行，
请求次数保持无限额，显式任务预算仍逐项生效。
`Task` 持久保存 budget、usage 及可空 completion。
`agent.task_budget/v1`、`agent.task_usage/v1`、`agent.task_completion/v1`
分别承载预算、累计准入预留和完成事实。

实际请求准入涵盖重试、故障转移、上下文生成及显式父任务的内部子域生成。
输入和输出采用持久预留，失败与取消保留预留；工具计数包含失败调用及完成调用。
`TaskBudgetExceeded` 携带 `TaskBudgetDimension`，维度为 ModelRequests、
InputTokens、OutputTokens、ToolCalls。当前预算尚未包含活动时长。

`task_complete` 的输入 Schema 仅接受非空 `summary`（最多 8192 字符），
必须单独成批调用。真实 caller、当前 Run、Task 与 lease 由宿主绑定；
检查点确认完成事实后交付真实回执，工具、Scope 和子域排空后才进入
`AwaitingReview`。可信 `Accept` 另行转为 `Completed`，自然语言声明保留为正文。
当前完成工具仅支持摘要参数，尚无 `status=failed`。

有理由退出通过独占批次的 `task_stop { blocked, reason, evidence }` 提交。
无人值守审查由独立 reviewer 的 `task_review { accepted, reason }` 完成；
目标及成果版本由宿主绑定，真实 Run 排空后应用结论。
人工及自动审查通过后均进入 `Completed` 才释放后继。

Snapshot/v6 的 `task_metadata` 映射保存 v1 的 TaskMetadata、TaskShadow、
TaskReview、ReviewBinding、ReviewVerdict 和 TaskStop 结构。
Command/v9 增加 AssignTask、StartAssignedTask、SetTaskDependencies、SplitTask
和 StopTask。拆分草稿以 TaskSplitNode/v1 传递，整个子图校验后原子发布。
预算链、暂停及审查恢复边界见[任务契约](TASKS.md)。

`TaskCompletionRejected` 携带 NotExplicitTask、Stale、AlreadyCompleted、
Cancelled 或 MixedBatch。模型声明 `tools=false` 或使用外部 backend 的显式
Task 在付费生成前返回 `TaskCompletionUnavailable`；外部完成通道尚未实现。
普通轮次沿自然结束路径进入 Completed。

## 方法与接口

下表省略外层`composition_compat::Result`；内层`Result<T, Error>`是业务结果。
对象失活、错契约、错字段与能力解码失败属于桥接错误。

| 接口 | 方法输入 | 输出 |
|---|---|---|
| `agent.model_<别名十六进制>/v6` | `generate(ModelRequest, ModelObserver)` | `Result<(), Error>` |
| 同上、`api.model_client/v6` | `tokens(TokenInput)` | `u64` |
| `agent.model_observer/v4` | `push(ModelEvent)`、`admit_retry()`、`cancelled()` | `Result<(), Error>`、`Result<(), Error>`、`()` |
| `api.adapter_<API type十六进制>/v8` | `describe()`、`open(OpenRequest)` | `Descriptor`、`Result<ObjectRef<ApiModelService>, Error>` |
| `agent.tool_<工具名十六进制>_<代次>/v3` | `execute(Invocation, ToolObserver)` | `Result<ToolOutput, Error>` |
| `agent.tool_observer/v2` | `authorize()`、`progress(String)`、`cancelled()` | `Result<(), Error>`、`()`、`()` |
| `agent.tools/v2` | `snapshot()`、`register(ToolSpec)` | `Vec<ToolSpec>`、`Result<(), Error>` |
| `agent.model_budget/v2` | `acquire(String, ModelObserver)` | `Result<(), Error>` |
| `agent.context/v6` | `project(Projection)`、`guidance(Projection)`、`compress(Compression, CancellationService)` | `Result<Projected, Error>`、`Result<String, Error>`、`Result<Option<Summary>, Error>` |
| `agent.coordinator/v5` | `command(Command)`、`snapshot()`、`subscribe()` | `Result<Id, Error>`、`Result<Snapshot, Error>`、`ObjectRef<EventStream>` |
| `agent.events/v2` | `next()`、`close()` | `Result<Event, Error>`、`()` |
| `agent.policy/v2` | `authorize(Request)` | `Result<AuthorizationReply, Error>` |
| `agent.permission_control/v1` | `commands()`、`execute(String, Option<Id>)` | `Vec<Descriptor>`、`Result<String, Error>` |
| `agent.answer/v2` | `wait(CancellationService)` | `Result<Answer, Error>` |
| `agent.journal/v2` | `append(Snapshot)` | `Result<(), Error>` |
| `agent.workspace/v2` | `acquire(PathValue, CancellationService)` | `Result<(), Error>` |
| 同上 | `resolve(PathValue, String, bool)` | `Result<PathValue, Error>` |
| 同上 | `complete(PathValue, String)`、`create(PathValue, PathValue)` | `Result<Option<String>, Error>`、`Result<(), Error>` |

生成、目录注册、配额、锁和订阅在提供者侧保留`TypedEffect`。
客户端返回解码业务值，资源回执归调用作用域；输出解码失败也必须保留逆操作。
`api.model_client/v6`的generate与普通模型同形。

动态Adapter通过`contract(name, version)`声明主版本；内置工厂及Provider与
ComponentTarget::Adapter的缺省版本为8。语言Backend和未改Shape的
`agent.cancellation/v1`保持独立版本。

显式发现设置为`agent.discovery_settings/v1`，由Provider和OpenRequest携带。
可选`api.discovery_<API type十六进制>/v2`的describe返回认证与分页声明，
discover接DiscoveryRequest v2/CancellationService并返回`Result<Candidates, Error>`。
`agent.discovery_request/v2`携带provider、provider_endpoint、settings、
api_key_env、api_key与timeouts；Description及Candidates保持v1。
同组件实际导出该接口才表示支持；发现共享Provider配额和重试。
候选没有生成预算，发现结果须显式配置后才发布为模型。

`agent.answer_value/v1`区分User、Approval和PreparedLua。Question正文作为数据，
准备失败保留业务Error。AuthorizationReply::Pending等待准备，Wait等待人工授权，
Question等待用户正文。注册复核取消、lease、代次，并在Journal确认后交付PreparedLua。

## 可移植模块能力

可信组合根可显式安装 `module_capabilities`，让内置与外置组件声明相同依赖：

- `agent.module_tools/v1`提供真实工具登记、执行回调及精确代次撤销。
  initialize取得的`module_tool_session/v1`让注册跨短命管理调用存活，
  父组件清理撤销全部注册；直接register则归调用者作用域
- `agent.module_attachments/v2`使用同一宿主指定附件域：
  `import(bytes: Vec<u8>, source: String) -> Result<ImageRef>`保持原格式、
  像素、字节和总配额校验；`read(image: ImageRef) -> Result<Bytes>`返回
  typed bytes，复核常规文件、8MiB上限、引用大小、SHA-256及格式/尺寸。
  方法外层保留组件调用Result，内层保留业务Error；缺失/损坏/伪造引用
  返回InvalidArguments，IO错误保留类型。能力由core调用域明确授予可信
  协议边缘，ImageRef仅为身份数据。没有目录枚举、任意路径或GC权限；
  ACP仅读取真实Run显式用户图片，读取失败不会启动外部进程
- `module_audit/v1`沿原审计权威记录关联、计数和终态；
  `module_candidates/v1`只登记候选，批准权与Journal确认留在原协调器
- `module_coordinator/v2`只授予可信ACP provider，方法携带Command v9和Snapshot v6；
  `module_coordinator_session/v2`提供相同DTO的连接能力，内部`agent.acp/v2`引用它。
  连接级session关闭
  唤醒长轮询，取消并排空自身创建的Agent，不创建第二个Actor或Runtime
- `module_execution/v1`发布完整Agent提供者，使用execution/observer v2
  转交真实Run的文字、远端报告和实时权限回调，不伪造模型请求

工具控制与执行观察者的`subscribe_cancel`接收已知`module_stop_signal/v1`
对象并立即返回，取消经独立受管调用唤醒模块局部令牌。
完成和清理信号优先于取消，已接受回调仍完整排空。
已知对象、ToolOutput与ImageRef保留原Shape，业务JSON只在声明的Data字段出现。
需要Tokio I/O的原生模块使用`export_async_module!`与宿主isolated加载器；
库内专属线程退出并join、TLS析构完成之后才能物理卸载。

## 固定DTO与开放字段

DTO版本与方法主版本独立，字段与变体精确匹配；未知、缺失字段和错误身份直接拒绝。
稳定身份由protocol/字段清单声明，不能使用Rust模块路径充当身份。

- `agent.command/v9`包含精确候选批准ApproveCapability、撤销RevokeCapability，
  以及ReplacePermissions和显式任务的开始、依赖、拆分与停止命令
- `agent.snapshot/v6`携带动态能力批准和展示用tool_selections，
  保留默认模型来源、requested/resolved/reason选择记录和task_metadata
- `agent.role/v4`保留tools/capabilities/permissions，并携带最终排除的
  disabled_tools与disabled_capabilities；RawRole的extends及mode由配置边界解析；
  规则复用agent.permission_rule/v1，字段与正则语义见PERMISSIONS.md
- `agent.permission_denial_source/v2`增加Role变体，序列化与审计标签为role
- `agent.command/v9`包含CreateExternalAgent和RegisterProvider的模型层路径，完整外部执行主体与模型独立
- `agent.agent/v2`新增backend；None表示本地模型/工具循环
- `agent.execution/v2`与`agent.execution_observer/v2`连接完整Agent提供者，
  回调权限由真实Run对应的Policy复核，远端工具明确标记remote_reported
- `agent.error/v9`包含RequestInterrupted请求插话分类、Credential与Lsp的类型化失败，
  以及PermissionRejected的脱敏类型化权限分类、
  结构化ModelHttp.code及NoAvailableModel；FileAccess携带path和FileFailure，
  SourceChanged携带expected/actual；显式任务错误包含TaskBudgetExceeded、
  TaskCompletionRejected与TaskCompletionUnavailable，分别携带dimension、reason与model。
   旧v3名义身份明确拒绝
- 当前工具记录使用`agent.tool_execution/v2`并引用`agent.error/v9`。
  旧工具展示器v2固定使用`ToolExecution1`的`agent.tool_execution/v1`
  和`agent.error/v8`；旧合同无法表达的新错误保留在当前业务记录，
  由宿主的中立展示路径处理。
- `agent.tool_spec/v2`包含可空default_policy；authorization_request/v2引用完整工具声明
- `agent.approval_policy/v2`与approval_settings/v2保留旧规则并增加字段规则、revision与audit；approval_source/v2保留字段策略来源
- `agent.retry_policy/v4`携带有序 rules、failover 及可空尝试上限；
  `agent.retry_rule/v2`保留独立条件、继承／无限／限次三态与退避覆盖
- `agent.model_request/v3`携带可空cache_key及thinking；thinking使用
  `knowledge.thinking/v1`的Off/Minimal/Low/Medium/High无载荷枚举
- `agent.context_compression/v2`与`agent.context_historian/v2`携带可空thinking
- `knowledge.maintenance_config/v3`携带task_models；`knowledge.job_request/v2`
  携带thinking；`knowledge.task_model/v1`与`knowledge.task_models/v1`描述路由
- 模型事件v3包含UsageDetails及Replay，事件与取消协议保持原版本
- `agent.message/v3`融合blocks、replay和recorded_at_ms；Task/v3通过 Execution
  保存附件和交接权限域，并携带 budget、usage、completion
- `agent.request_record/v5`保存usage、context_usage、冻结指令来源、工具选择来源链，
  以及thinking、parent_request和完整failure链
- `agent.model_config/v4`携带prompt_file、已解析身份、预算、input_modalities、tools和
  thinking_levels；未知模态只允许文字
- `agent.provider_config/v4`携带可空api_key，与api_key_env互斥；
  `agent.adapter_open/v4`通过provider字段传递完整来源声明
- `agent.credential_source/v1`为Literal(String)或Command(CredentialCommand)，
  `agent.credential_command/v1`携带argv与timeout_ms；
  `agent.credential_failure/v1`为固定无载荷分类：RegistryFull、
  MissingEnvironment、InvalidValue、Spawn、Exit、OutputLimit、Timeout、Read
- `agent.model_usage/v2`的input包含缓存，output包含reasoning；各细项为可空绝对快照

Command v8 同时包含 SendMessage、StartTask、SetThinking、Interject、StopCurrent、
ClearSession 和 SetSupervisor。Snapshot v5 同时保存 turns、internal_executions、
thinking、agent_thinking、run_sessions、subagents、supervisors 和 interjections，
禁止按单功能裁剪固定字段。
Coordinator/Engine v5 使用同一完整 DTO 闭包；Rust、Lua 与原生模块同步重编译。
Role v4和拒绝来源v2由完整DTO闭包传播到Command、Snapshot、Task、Error；
提供者与消费者从同一声明生成新指纹，旧Role身份明确拒绝。
角色与规则在 Rust、Lua 和晚编译 C ABI fixture 中走真实组件调用验证。
`agent.events/v2`只传Event的sequence/kind，保持原字段和版本。
ProviderExhausted保存全部attempt分类、状态与阶段时限，ThinkingUnsupported
保留目标模型和等级；两者属于Error v8的类型化业务错误。

Command v8新增StartBtw { agent, text }、WithdrawInput { agent, id }与
UpdateInput { agent, id, text, blocks }，撤回id可空，空值选最新待发项。
`agent.interjection/v3`保存withdrawn，`agent.subagent_domain/v3`保存
read_only与parent_sources。Actor统一裁决FIFO交付、LIFO默认撤回及指定ID编辑，
已交付或已撤回项返回InvalidTransition，终态转移先核销后排入普通轮次。
btw拥有独立快照与只读ceiling，父来源与实时权限继续复核；父Run结束、取消或
权限修订触发回收。根btw.enabled默认true，false时StartBtw返回ToolUnavailable。
Lsp错误保留Spawn/Protocol/Crashed/Shutdown/Timeout/Retired/Remote/
Unsupported/Encoding/Uri/Document/Limit分类，取消保持Error::Cancelled。

旧DTO须同步重编译，Journal缺失新增可选字段按空值恢复。
Message.recorded_at_ms为宿主接受原始消息时的UTC毫秒；构造器与投影保持未知。
新任务用户消息绑定真实Run，旧历史省略未知时间以保持原digest。

`agent.context_usage/v1`提供同次投影input/capacity/output_reserve/input_budget、
estimated_parts及互斥segments。归因沿用预算总量，分项为估算值，独立 tokenizer 账单单独核算。
`agent.context_inspection/v2`返回同源只读候选用量，不增加生成调用。
当前输入按Run/草稿坐标，runtime按物化结构识别，禁止扫描正文标签猜来源。
ContextUsagePart/v2增加Image，先保留与输入预算相同的图片瓦片估算，
其余总量按文字结构最大余数归因；八项合计恒等input。
私有agent.context_tools/v1的execute接agent、封闭工具名及Data参数，
返回Result<Data,Error>，复用可信Client权威；普通组件清单禁止授予此权限。

`knowledge.entry/v2`保留首次发布时间，更新或归档保持它。
`knowledge.search_selection/v2`携带含端点from_ms/to_ms，`knowledge.query/v3`
携带offset（至多10000）；日期过滤先于候选截断与付费检索。
未知时间仅匹配无日期限制的查询。

ImageRef保存摘要、尺寸、MIME、来源和大小；二进制经受管附件根解析，
HTTP边缘才生成data URL。ToolOutput将结构化value与content块分离。
ModelReplay至多512KiB/128项，绑定Adapter/Provider/endpoint/远端模型域。
summary独立于最终正文，Debug隐藏内容；Worker按实际请求目标域过滤投影副本，
同域opaque保留，异域保留可移植正文和工具配对。Journal中的原始信封保持完整。
直接绕过Worker传递异域信封时，Adapter仍以明确Protocol错误拒绝。
退出投影时同时隐藏图片和opaque项，禁止opaque项重新引入已回收正文。

`agent.recovery_state/v3`携带物化候选、单调代次与工具选择来源；context_projected/v2返回
可空materialization。候选提交复核revision、lease、取消与持久化约束。
来源坐标、规则/工具/可见性签名和MaterializationReason为结构化字段。
`agent.context_materialization/v2`的tools_digest只编码模型可见的工具名称、说明、
输入Schema及工具顺序；selection_digest记录最近投影的来源修订。
仅来源或注册代次变化时重放前缀，候选提交和执行仍复核实时来源与代次。
本地format_version为3，旧指纹格式在下次请求重新物化。
能力目录协议与MCP接入见CAPABILITIES.md。

错误保留Conflict.expected/actual、ModelTimeout.phase/timeout_ms、
ModelHttp.status/code/message/retry_after_ms、CommandFailed的输出和truncated、
PartialEffects.message。模型End保留reason/raw_reason，异常或取消保持失败。

凭据来源声明仅在首次真实HTTP发送前求值；启动、open、token计数与配置查询
保持纯检查。进程内以Provider名称、Provider.endpoint和完整来源声明共享成功值，
覆盖Chat、Responses、语义与发现；并发首次获取串行，环境值成功后同样冻结。
获取失败允许后续重取，成功缓存仅驻留内存，重启后由真实请求重新获取。
用户直接填写的api_key仍属于源配置内容。发现磁盘缓存仅摘要绑定静态来源，
候选校验拒绝反射已登记秘密的ID。

命令argv为1..128项，timeout_ms省略默认10000，合法范围1..300000毫秒；
stdout最多16KiB，移除尾部CR/LF后须为非空可见ASCII Bearer值。
取消返回Error::Cancelled，其他获取错误保留CredentialFailure固定分类，
原始OS错误、argv与命令输出留在私有边界。Authorization头设置sensitive，
已登记值按最长优先在错误与文本日志出口脱敏。
秘密表上限256项/1MiB，来源表上限256项/2MiB；满额返回RegistryFull，
保留旧值保护迟到日志，已有来源及重复秘密继续复用；新值登记失败阻止HTTP发送。
长期运行达到上限后须重启。格式与可信命令边界见
[Provider凭据说明](../app/PROVIDERS.md#凭据来源与首次请求)。

Provider只在首事件前重试。HTTP状态和供应商code分别保留类型，规则AND匹配、
依次首条命中；401/403、权限、配置、协议、取消和回收失败保留硬边界。
每次额外尝试通过同一观察者的admit_retry复核用途费用；该控制方法没有模型事件，
不会重置发布锁存。后台回执把额外持久预留计入Publication，预算拒绝早于HTTP。
HTTP与RetryFailure的Debug隐藏消息及code；详细边界见[重试规则](../app/PROVIDER_RETRY.md)。

开放JSON经Data::from_json/into_json转换，不经文本或serde DTO中转。
工具参数/结果、Schema、Provider options、Model parameters均为无能力Data。
Map无法伪造Record/Variant/Object/Handle。原生JSON工具遇不可表示Bytes明确失败。

名义枚举载荷使用有含义字段名：ModelEvent::Text为text，Call为call，End为finish。
TokenInput v2区分Text、Messages、Tools及完整Request；Request包含消息与
工具，使最终投影和任务准入沿同一服务计算校准后的完整输入。
模型计数接口拒绝消息列表JSON文本。
快照中BTreeMap使用类型化(key,value)列表，拒绝重复键并保持精确u64键。

## 路径

`composition_compat::path::PathValue` 在 `compat/src/path.rs` 声明，
沿用 `agent.path/v1` 身份：Unix.bytes为原始Bytes，Windows.units为UTF-16列表。
只在对应操作系统还原PathBuf；外平台表示返回ValueType错误，禁止有损路径转换。
公开路径补全仍返回文本，遇非UTF-8项返回InvalidOutput；解析和锁身份保持无损。

`orchestration/src/protocol/tests.rs` 穷举Windows载荷u16；Unix验证原始字节及外平台拒绝。
Windows主机上的`cargo test -p magumu_orchestration --lib protocol::tests`才验证实际
from_wide/encode_wide，包括未配对代理项、代理对、NUL和空值。

## Lua模型与回调

通用代理直接接收Record/Variant：

```lua
local request, observer = args[1], args[2]
assert(request.output_limit.case == 'some')
if request.thinking.case == 'some' then
  assert(request.thinking.value.case == 'High') -- 示例覆盖值
end
observer:push(ctx:variant('agent.model_event/v3', 'Text', {
  text = '实际模型回复'
}))
observer:push(ctx:variant('agent.model_event/v3', 'Finished', {}))
return ctx:variant('Result', 'ok', nil)
```

Option显式使用some/none，禁止用nil省略必需字段。
精确无符号整数使用ctx:integer(text,false)；空List保留标记，空Map保持Map。
Adapter.describe返回adapter_descriptor/v1，open返回Result.ok中的model_client/v6。
纯转换工具IO为tool.input/v2和tool.output/v2，仅传Data且未获其他服务权限。
观察者和回答对象归原调用者作用域，完成后显式唤醒取消等待并撤销发送权。

### 分页数据与原生/Lua边界

`fs.read`、`fs.search`和`history.read`的JSON结果仍通过ToolOutput.value的
开放Data传输；C ABI与Lua共享相同Data契约，无语言专属分页编码。
`fs.read`的next是含来源版本及字节/行坐标的对象；缺失complete表示完整性未知，
禁止将旧结果或未知partial视作完整。history.read的offset以Unicode标量计，
metadata独立于原文text；JSON对象正文只编码一次，禁止再包整条审计记录字符串。
fixture见`orchestration/tests/fixtures/tool_page.json`，公开Lua工具往返和原生ComponentValue
往返共同核对该结构。FFI动态模块必须同步重编译Error v5，C ABI自身版本保持。

## 生命周期与验证

首事件为重试边界。attempt结束先唤醒取消观察者，等待实际生成收尾并清理Scope，
再释放Provider配额；仅首事件前可重试错误进入退避。
实时授权、锁后授权、Run lease、注册代次、caller、代码owner与原签发者保持原约束。

应用桥运行 `cargo test -p magumu_orchestration` 及严格 Clippy；最小内核另跑
`cargo test -p magumu_agent`，中立传输另跑 `cargo test -p magumu_model`。
应用测试覆盖类型化客户端、Lua往返、本地HTTP/SSE、
配额/退避/活跃响应取消、撤权、慢Journal、完整错误、旧协议拒绝与路径转换。
测试只使用本地回环和显式夹具，零付费请求。
