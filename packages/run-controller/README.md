# magumu_agent

为 magumu 提供本地多 agent 执行、按角色限制的工具及任务调度

运行时区分 agent 身份、对话会话、任务归属和执行尝试，
与组合内核运行在 Tokio `LocalSet` 上。Lua 由可选语言组件提供。

## 文档导航

- [交互工作流](../../doc/dev/app/WORKFLOW.org)：角色、模型、思考等级、故障转移、
  插话、两级 Esc、内部子任务及 `/clear`。
- [能力组](../../doc/dev/agent/CAPABILITIES.org)与[工具权限](../../doc/dev/agent/PERMISSIONS.org)：工具选择和实时授权。
- [VCS 工作区](../../doc/dev/agent/VCS.org)：Git/JJ 服务、隔离工作区及回收约束。
- [上下文](../../doc/dev/agent/CONTEXT.org)、[结构化协议](../../doc/dev/agent/PROTOCOL.org)与
  [应用配置](../../doc/dev/app/CONFIGURATION.org)。
- [动态组件](../app/components/README.md)与
  [Lua 语言支持](../language-lua/README.md)。

## 运行

```sh
cargo run -p magumu -- --memory
cargo run -p magumu -- --config packages/app/config.example.json --memory --headless
cargo run -p magumu -- --config packages/app/config.example.json
```

未配置模型时保留配置引导；生成返回 `NoAvailableModel`，不会构造模拟回复。
配置字段说明与模型目录接入见[模型目录](../../doc/dev/app/MODELS.org)

## 运行时 API

以下展示调用顺序，`config/models/journal/recovered_snapshot` 由宿主装配：

```text
let tools = Tools::default();
let registrations = tools.builtins()?; // 工具可用期间保留注册句柄
let client = start(config, models, tools, journal, recovered_snapshot)?;
let events = client.subscribe();
let snapshot = client.snapshot().await?;
let agent = client.command(Command::CreateAgent {
    name: "审查员".into(),
    role: "reviewer".into(),
    model: "provider/main".into(),
    workspace: working_directory,
}).await?;
// 普通消息使用 SendMessage；显式任务使用 StartTask 或 CreateTask 后 Assign
client.shutdown().await?;
```

必须在 LocalSet 内创建运行时。客户端命令和订阅均有界；先订阅再读取初始快照，忽略序号不大于快照的事件。接收者落后时重新获取快照。只有一个协调器持有权威状态，UI 不自行决定任务完成

组件扩展使用[结构化协议](../../doc/dev/agent/PROTOCOL.org)，直接传递有类型的请求、图片块、
结果、事件和错误。各接口契约以协议文档为准。
用户配置使用无版本 JSONC，支持行块注释和尾随逗号，嵌套对象严格拒绝重复键。
未知字段、非法 null、根 version 和 Provider.adapter_version 在加载时拒绝。
Adapter 按实际发布名称唯一解析 major，歧义明确报错；Journal 使用 JSONL。

## agent、任务与执行

- 角色默认继承内置Object根，extends指定父级，merge/replace控制增量或完整覆盖；
  permissions按Rule.id合成，最终禁用项及父ceiling继续约束工具
- agent 实例选择角色、模型、规范化工作区及独立会话
- 普通正文经SendMessage在空闲时创建ConversationTurn，忙时按FIFO插话；
  主Run结束后剩余输入按原稳定ID转普通轮次，可按ID修改或撤回待发项
- 任务包含目标、验收说明、可选父任务与依赖、执行者、修订号和执行权租约
- Run 记录一次尝试、模型请求的提示词和工具快照、文本、用量及终态结果

`Snapshot.turns` 保存普通轮次，`Snapshot.tasks` 仅保存显式 Task，
`Snapshot.internal_executions` 保存内部子域。`Run.subject` 区分三种执行主体。
普通轮次自然结束为 `Completed`，`/interject` 才向当前 Run 交付插话。

每个 agent 同时执行一个前台主体。不同 agent 在全局和单模型限额内并行。
规范化工作区根路径重叠且任一角色可写时互斥，只读角色可以共享目录树。

显式任务由 Unassigned 进入 Queued/Blocked、Running。模型单独调用
`task_complete`，参数仅含非空 `summary`（最多 8192 字符）；宿主依据真实
Run 与 lease 绑定完成事实。检查点确认、真实回执交付及工具、Scope、子域排空后
才进入 AwaitingReview。可信用户另行 `Accept` 后进入 Completed，返工创建新尝试。
自然语言完成声明仅作为正文，完成参数尚无 `status=failed`。

`/task` 的四个预算选项对应 `TaskBudget.max_model_requests`、`max_input_tokens`、
`max_output_tokens`、`max_tool_calls`，均为正整数。请求次数省略时，仅在
`max_steps` 为 `Some` 时补入默认值；`max_steps=null` 表示持续执行，请求次数
保持无限额。显式任务预算仍逐项生效，其余维度省略时保持无限额。
实际请求包含重试、故障转移、上下文生成
和内部子域生成；输入与输出采用持久预留，失败及取消保留预留。工具计数包含
完成调用与失败调用。超限返回带维度的 `TaskBudgetExceeded`，活动时长预算尚未提供。

模型声明 `tools=false` 或使用外部 backend 时，显式 Task 在付费生成前返回
`TaskCompletionUnavailable`；外部 backend 的显式完成通道尚未实现。
语法与操作见[运行控制](../../doc/dev/app/RUN_CONTROL.org)。暂停、取消和交接等待在途工作排空；
旧 Run 停止后才转移执行权，旧交互仅对原租约有效。

暂停以合作式方式结束当前尝试。恢复时利用已记录对话和工具结果开启新尝试，不恢复任意挂起的原生调用栈或自动重放工具。后提交的显式取消会覆盖待处理的暂停或交接意图

邮箱消息具有结构，并作为数据加入接收者下一轮模型上下文。委派任务继承工具和执行权限上限。公开 Client 是可信用户控制接口；模型工具不能伪造发信者或任意管理命令

`create_worktree` 或 TUI `/worktree` 创建 Git/Jujutsu 工作区，不重置现有文件。任务完成不会自动合并代码。创建实现 agent 时指定独立路径，再通过正常版本管理操作审查和合并

## 工具

| 工具 | 行为 |
|---|---|
| `fs.read` | 读取 UTF-8 文件，最大 1 MiB |
| `fs.list` | 返回排序后的目录项，最多 4096 项 |
| `fs.search` | 字面文本搜索，最多 200 个匹配、访问 10000 项；跳过版本管理目录、构建目录和符号链接 |
| `fs.patch` | 只有完整预期内容精确匹配时，才替换整个文件 |
| `process.exec` | 显式程序与参数数组，不隐式使用 shell；始终需要授权 |
| `agent.send` | 发送有关联身份的 agent 消息 |
| `agent.delegate` | 在继承权限内创建和分配子任务 |
| `agent.create` / `agent.handoff` | 经授权创建 agent 或转移执行权，不扩大调用者角色权限 |
| `component.list` | 查看已注册工具定义和代次 |
| `component.load` / `component.retire` | 经授权动态注册或退役 Lua 工具 |
| `agent.ask` | 等待用户回答 |
| `history.read` | 有界读取原始消息和工具结果，检查 agent 与任务访问权限 |
| `ctx_reduce` | 将稳定来源排入pending队列，允许重建时才退出投影 |
| `ctx_expand` | 按稳定消息身份恢复message/content/call slot，支持有界范围续页 |
| `ctx_search` | 检索当前会话已退出投影的本地原文，返回恢复锚点 |

工具定义包含严格输入输出模式、注册代次、权限和并行策略。支持的 JSON Schema 2020-12 子集为：type、description、properties、required、布尔 additionalProperties、items、enum、minimum/maximum、minLength/maxLength、minItems/maxItems。`$schema` 只能指定 2020-12 方言。未知关键字直接拒绝，不静默忽略

工具名最多 31 个 ASCII 字母、数字、点、下划线或连字符，以便在供应商函数名限制内无冲突编码。宿主保留 agent.*、component.*、history.read 及上述三个ctx工具名。在当前明确子集中，整数字段必须使用 JSON 整数表示，不把小数或指数浮点编码强制转换为 ID

模型请求只包含当前有效角色允许的工具。执行时在用户授权和工作区锁等待后，重新检查实时角色、委派上限、任务租约和工具代次。注册新工具不会自动授权；同名替换产生新代次，不把旧快照悄悄重定向到新实现

仅当整批工具均声明为可安全并行的只读操作时，最多四个工具并行；其他批次串行。不可并行工具共享规范化工作区锁

工具输出记录与模型呈现分离。超过 8 KiB 的输出转换为有界预览及 `(run, call)` 历史引用。文件和进程适配器还有独立上限；进程 stdout、stderr 各捕获最多 256 KiB，并明确标记截断。进度有界，中间片段可合并或丢弃，最终结果保留

取消进程时终止并回收进程树，Unix 使用进程组，Windows 使用 taskkill。取消不会撤销已写文件或外部副作用。写操作不自动重试

非零退出返回 `CommandFailed`，携带有界 stdout、stderr 和退出状态。原生工具 panic 或可能发生部分文件写入时返回 `PartialEffects`，避免误判为尚未执行、可安全重试

## Lua 工具

通过 `/load packages/app/tools/greet.json` 加载严格 JSON 定义，或配置 `lua_tools`。源码返回 `function(arguments, context)`，生成可表示为 JSON 的结果

宿主使用现有兼容层 Loader、全新 LuaJIT 状态和调用级内核 fiber。输入输出都是显式、有所有权的值。每次调用结束即清理，不积累到 agent 退出

工具配置关闭 JIT，限制 16 MiB 内存，安装全局协程指令 hook：最多 200 万条指令，状态生命周期墙钟预算为 2 秒。移除文件、OS、package、debug 和 JIT 全局项；输出必须通过结果，不能 print。这是可信代码的合作式限制，不隔离恶意原生代码或任意阻塞 C 函数

通用 Lua 后端仍单独提供完整合作式组件 API。当前 agent Lua 工具配置只暴露输入输出服务，不隐式授予 shell 或文件系统权限

## 上下文压缩

默认请求使用稳定前缀物化：系统规则、M0历史基线、M1增量、会话尾部，
最后追加实时任务状态。普通轮次不重新缩减已经发送的旧片段。
物化、回收边界与诊断见[上下文指南](../../doc/dev/agent/CONTEXT.org)

`/inspect context`只读展示下一次统一上下文候选；可用`-- 临时正文`模拟追加，
`--page N`检视大上下文。不会生成摘要、创建任务或提交回收，
未来Task/Run尚未创建时明确显示未知

原始会话消息保持完整。每轮请求重新组装宿主与角色规则、实时任务和权限状态、可见工具快照、历史摘要及近期原文

预算使用模型适配器计数器；默认采用保守 UTF-8 字节上界。扣除输出预留、工具模式和安全余量后，先逐级缩减可恢复的长工具结果预览，保留调用配对、成功或失败标志及原始消息索引，不修改原始历史。通过 `history.read` 的 run、message_start、message_limit 选择原文，再用 offset/limit 分页。模型被告知当前 Run ID；此读取仍受角色和任务权限约束

最新完成的工具批次优先保留完整正文，包括刚通过 history.read 恢复的内容；旧工具历史先缩减，恢复说明只在宿主规则中提供一次，避免占位信息反过来耗尽预算。硬预算仍不足时，先将较早的助手长说明改为带原始消息索引的摘录，保留未显式回收的用户正文及工具调用结构；最新批次确实仍无法容纳时才截取正文，且保留非空摘录，不降为纯引用。预算预览不能作为权限拒绝的证据

在物化/发布机会中，投影输入超过预算80%时尝试自动压缩；
稳定前缀重放不因同一软阈值每轮重复请求摘要。
所有原始消息保留；不可再缩减的内容仍超硬预算时返回`ContextBudgetExceeded`

压缩在较早、已闭合的历史中选择未被墓碑截断的连续后缀，保持工具调用与结果成组，
并保留最近四条消息。按有界片段摘要原始记录，关闭工具；来源范围和摘要值由宿主固定，
不以模型是否逐字输出英文章节名作为有效性条件。候选摘要保留来源摘要值、范围、
生成器和上下文版本。失败、取消或超预算候选不替换旧版本；生成前再次检查重建请求预算

自动压缩最多等待 30 秒，期间界面明确显示压缩阶段。压缩失败或候选不合预算时，如果原投影请求仍在预算内，就保留旧上下文继续生成并记录警告；若仍超预算则明确报错。取消请求不会被降级逻辑吞掉

摘要属于可能出错的笔记，不作为权威状态。任务归属、权限和工作区从实时状态读取。`history.read` 恢复细节；F7 查看摘要来源，F8 查看实际提示词与工具快照

`/rebuild` 停用已有摘要并清空投影操作和派生compartments，作废在途Historian代次；稳定来源及原始历史保持不变。之后可以基于原始消息重新压缩

`/ctx-flush` 在空闲时保留原文、摘要和pending队列，只要求下一请求重新物化。
它不发送模型请求；与恢复全部原文的`/rebuild`作用不同

### 可恢复投影（2026）

角色的 `tools` 显式加入 `ctx_reduce`、`ctx_expand`、`ctx_search` 才会暴露相应工具；不自动扩大既有角色白名单。启用恢复工具后，模型历史正文带 `session/message/ordinal` 来源头，`message` 是持久化身份，`ordinal` 仅供显示。重复正文和跨Run重复call_id不作为匹配依据；工具结果保存原调用的稳定owner/slot

```json
{"session": 2, "message": 901, "part": "content"}
```

以上参数可用于stamp或展开；展开另支持 `offset`、`limit`（1..8192字符）、`message_limit`（1..20）和 `part=call` 的 `slot`。范围的总输出预算仍为limit，返回 `next_source/next_offset`；不把每条消息都展开到最大值。`session` 省略为当前会话；跨会话读取逐消息检查同任务授权，回收只能修改自己的会话

stamp返回操作结果，不承诺即时省token。队列保存在Journal；默认缓存窗口内
保持Pending，到空闲到期、预算压力或前缀重建边界，先确认原文检查点，
再按输入预算1/8（至少1024字节）的尾部窗口、最新工具弧和刚恢复正文保护重建。
操作有 `Pending/Applied/Rejected` 状态；原文未落盘或仍受保护时保持Pending。
回收只替换正文为恢复锚点，不删除调用/结果骨架。
刚恢复原文保护到完整响应，失败、截断或取消不消费保护

`session.recovery.stats` 区分原文、受保护、pending和applied的保守UTF-8字节量，并提供实际project输入计数、硬预算、投影revision和重建原因。Applied内容量不等于净省token，锚点也计入模型输入。`ctx_search` 组合会话原文与独立项目知识FTS；显式配置`retrieval`可使用embedding/rerank、Git提交档案及条件组件，默认不发语义HTTP。类型、来源授权、note作用域与当前投影已可见条目在候选截断和远端调用前过滤，更新revision或回收对应结果后可再次检索。配置和费用合同见[知识指南](../../doc/dev/app/KNOWLEDGE.org)

显式压缩命令在Actor外运行两层Historian，无工具、共用模型配额，并沿应用取消。`HistorianPlan/generate_compartments` 支持1..4层和独立层预算，所有层直接引用原文范围。发布重新检查source revision、完整工具弧、digest、generation和预算；全部层、摘要来源和对应pending操作一起发布。失败/截断/取消不推进覆盖范围。不会自动启动付费后台定时维护

自动压缩和显式Historian在发送模型请求前排除已删除来源：只压缩最后一个含删除来源的完整工具组之后的连续闭合历史，不拆开调用与结果，来源编号保持原始位置。没有剩余范围时自动压缩返回空候选，显式计划返回`SourceDeleted`。删除正文不会重新发送给摘要模型；Journal原文不改。本地`search`与`expand`共用来源有效性检查，已删除正文不返回preview；此约束也适用于未装配知识库的`ctx_search`

宿主可以预设 `RecoveryState.project` 作为稳定项目域；默认新会话按规范化workspace生成worktree域。此域不是授权凭据，共享项目知识的范围由独立知识组件决定。`PromptInstructions` 接收已验证的指令快照，按宿主→全局→项目→角色→APPEND拼装，可将 `assemble()` 结果传入 `Projection.system`，文件发现和Config由宿主负责

## 模型适配器

公共运行规范由内嵌 `packages/context/prompts/runtime.md` 提供，所有交互角色共享；
角色模板只描述职责，覆盖角色正文时公共层继续保留。
当前时间、规范工作区、有效语言、实际模型和 Provider 身份进入请求尾部 runtime
数据段，稳定 system 与 M0/M1 前缀沿用冻结内容。模型模板按真实远端模型 ID
精确选择，Provider 名称与本地别名独立于模板选择。
来源、覆盖与尾部时刻规则见[模型提示词](../../doc/dev/app/MODEL_PROMPTS.org)。

`HttpModel` 支持 OpenAI 兼容 **Chat Completions SSE**：分片 UTF-8、工具参数增量、usage、协议错误及取消。在线传输时，工具名无冲突映射为供应商允许的名称

配置使用Provider/Model结构：Provider选择组件提供的Adapter并配置端点、鉴权、超时和重试；Model定义远端ID、上下文和输出预算。agent以provider/model寻址，切换时预算同步变化。密钥从环境读取。内置API type实现Chat Completions与Responses，第三方协议通过Adapter组件接入；配置与扩展契约见[Provider指南](../../doc/dev/app/PROVIDERS.org)

测试使用本地回环模拟服务器。真实付费调用需要用户配置，测试套件不会发起

非成功 HTTP 响应返回 `ModelHttp`，包含状态码与有界的服务端错误说明；优先提取 JSON 的 error.message，并在离开适配器前遮蔽密钥回显。模型没有返回文本或工具调用时，执行以显式协议错误结束，不会静默完成。对话区显示最近 Run 的错误及可能已有的部分回复，agent 列表显示 FAILED

## 持久化

默认按工作区把日志放在 XDG_STATE_HOME、LOCALAPPDATA 或 `~/.local/state/magumu` 下。`--journal PATH` 指定文件，`--memory` 禁用磁盘持久化

JSONL 日志使用独占锁。持久化业务检查点保存原始消息、任务状态、调用结果、授权、摘要和请求快照。文件超过 32 MiB 时原子压缩冗余旧检查点；最新检查点仍包含完整保留的业务历史

Journal通过core受管服务和有序提交泵写入；等待磁盘期间仍可读取快照、取消任务。命令、授权和交互回答的确认必须等到对应检查点落盘，写入失败明确停止新工作。组件epoch、对象句柄与进程内诊断身份不进入恢复记录

恢复仅丢弃撕裂的末行。未完成执行和任务标记为 Interrupted（已中断），原排队任务转为 Paused（已暂停），等待显式恢复；待处理交互过期。**绝不自动重放工具**。已完成和待验收结果仍可查看；恢复的 agent 必须引用已配置角色、模型和有效会话

这是本地执行宿主，不提供恶意代码沙箱或分布式调度能力。外部工具副作用需要自己的幂等与补偿机制，版本管理合并保持显式
