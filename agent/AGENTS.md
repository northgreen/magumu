# agent 执行与调度

包名 `magumu_agent`，Rust 2024。必须在 Tokio LocalSet 中创建和启动；模型、工具和 Lua 可持有 Rc 等 !Send 对象

## 架构

- `config/components.rs`的assembly按整树导出校验，允许无导出根/中间节点但拒绝整图无导出；主接口标签取整图首个导出，外层requires/entry仍不得重复声明装配依赖。component_config覆盖严格JSON往返及拒绝路径
- `types.rs`：独立 Agent/Session/Task/Run 身份、任务修订与执行租约、命令事件快照契约
- `protocol/`：业务表示到固定ComponentValue DTO的显式字段映射。
  模型接口为v6，Adapter为v8，模型观察者为v4，Error为v8；ModelRequest为v3，
   Context为v6，Projection为v4，PromptInstructions为v3，
  Compression与HistorianWork为v2；工具执行/模型事件为v3，
  Command为v8，Snapshot为v5，Role为v4、Agent为v2，RequestRecord为v5，
  ModelConfig为v4、Provider/OpenRequest为v4，Coordinator/Engine为v5。
  DiscoveryRequest与api.discovery_<hex>为v2，Description/Candidates保持v1。
  事件观察接口agent.events/v2只传序号和事件种类，
  保持原形。其余契约见doc/agent/PROTOCOL.md。
  开放JSON字段仅显式转Data；类型化map拒绝重复键；PathValue无损或明确拒绝
- 公开协议的 PortableValue 证明沿 ProtocolField::Wire 和私有 DTO
  递归传递，包含命令、快照、附件、授权来源、模型超时与知识错误；
  不要求业务 JSON 实现证明，
  不改变已有 wire 身份、字段及指纹
- `module_capabilities/`：可选MCP/ACP模块的工具注册/回调/跨请求session、
  图片导入、审计、候选能力、可信协调器与完整外部Run能力。
  只授予公开portable契约，宿主保留唯一Application/Actor/权限/Journal；
  生命周期与调度约束见该目录AGENTS.md
- `config.rs`/`config/providers.rs`：用户文件使用严格字段校验的无版本JSONC，
  拒绝根version与Provider.adapter_version；Provider按实际已发布名称解析major，
  歧义报错。providers分离连接策略与模型身份/预算。提示词路径相对配置文件
  解析，显式工具白名单和权限标志。context_limit/output_reserve仅是程序内测试
  默认值；Provider预算来自Model定义
- `model_catalog/`定义纯数据目录、三态RawModelDeclaration与逐字段来源；AgentSettings的Serde和配置Reader先完成引用与覆盖解析，再构造有确定身份/预算的ModelConfig。模型ID按第一个斜杠拆分，name省略默认远端ID；跨目录同身份拒绝。配置说明仅从Schema导出
- `model_selection/`是身份缺失的唯一选择器：requested→当前默认→实际core目录发布顺序首项。default_model与SetDefaultModel只作用于之后的选择，Snapshot包含来源及选择记录；failover独立按显式Provider目标与全部attempt超时条件运行，不改变永久选择。无模型保留agent，调度失败返回NoAvailableModel且不创建Run
- `config/declarations.rs::AgentSettings`是角色、Provider、调度、检索与Lua工具字段/默认/文档的唯一声明；`Config`仅flatten组合它和其他所有者段，Deref保留借用字段访问。移动字段须经`config.agent`。Schema从同一类型派生，程序内测试预算serde/schema均skip；Reader apply保留已注入预算
- `agent/prompts/runtime.md`保存编译内嵌公共运行规范，所有交互角色共享同一正文。
  implementer/reviewer模板只描述职责；角色覆盖保留公共层，后台生成使用专用提示词。
  `runtime-context.md`由`runtime_prompt.rs`单次扫描槽位生成尾部实时数据；
  `PromptInstructions.model`按实际远端ID精确绑定稳定模型层。
   Prepare、外部后端与检视共读Engine拥有的指令快照；日期由Application
   启动时刻冻结为UTC的`YYYY-MM-DD`，跨秒、跨日及项目重载沿用。
   角色提示词修改只更新配置，已有正文保持；手动项目重载成功后，
   当前角色正文与来源指令按同一代次发布。实时权限、工具和任务继续核验。
   failover按实际目标绑定模型层，Projection携带显式角色身份。
  `runtime_time`仅供程序内固定时钟验收，磁盘配置保持原有字段边界。
  `default_role`精确引用现有角色，省略/null沿用roles首项；仅影响创建入口，
  恢复与显式角色保持原选择，模型由default_model独立选择。
- `coordinator::Engine`及内部启动只接收AgentSettings；start/start_in_application是校验后拆开Config的便利入口，start_with_knowledge显式接收AgentSettings。知识后台使用KnowledgeSettings投影，不持有全局Config
- `Config::parse/load`使用composition_config::ParsedDocument的JSONC边界；所有
  嵌套对象（包括开放options）先拒绝重复键。config/document.rs与parse_document
  保留机器协议严格JSON入口。显式文件加载只读至多2MiB常规UTF-8，自动发现和
  信任根由宿主负责
- `instructions.rs`：InstructionSnapshot/Source/Section/Inventory/Scope结构化ComponentValue DTO；system_for_role固定全局/项目→role→append，宿主规则由ContextBuilder先加，task仍为user/data。来源文件读取不进agent库；外部上下文适配器通过公开compress_with_output_limit桥复用原生压缩
- `coordinator.rs`：有界客户端命令通道、单写者业务状态和权限辅助方法
- `components/`：模型与上下文的core服务提供者/客户端、观察流和取消契约；宿主统一使用composition_host::Application，约束见该目录AGENTS.md
- `scheduler.rs`：队列和依赖调度、全局与单模型限额、规范化工作区写入互斥
- `components/execution*.rs`与`runner/external.rs`：完整外部Agent后端；Agent.backend
  独立于模型，真实Worker/Run/lease和资源监控保持。acp.bridge只作宿主权限决定，
  远端工具状态标记remote_reported。Config.external_agents声明受信argv与环境引用
- `dispatch.rs`：用户命令、任务分配与修订、暂停取消交接、邮箱和交互响应
- `runner/worker.rs`与`runner/tool_batch.rs`：协调器之外的模型工具循环与有界
  模型事件。同批调用按序准备，默认并发执行、全部排空后按原序回填；
  `tool_execution: sequential`或任一工具`parallel: false`使整批串行。
  `MAGUMU_PERF=1`且启用DEBUG tracing时，私有`runner/tool_timing.rs`
  记录准备、执行、结果编码及消息入队的单调阶段耗时，按agent/run和
  域隔离call摘要关联。原始call标识与工具参数保持在业务数据边界。
  发送阶段仅度量队列准入，不代表持久化确认。各阶段不能解释为文件IO或
  纯CPU时间。原生执行及文件读取内部阶段需要另行观测。
  默认关闭时跳过工具目录扫描和摘要。
  权限及工作区锁独立检查；取消仍补齐已提交调用的结果配对。
- 普通模型投影按实际请求连接域过滤异域replay，切模型、超时转移和工具后
  恢复原模型均保留同域状态与可移植工具配对；Journal原文始终保留。
  Prepare统一使用Snapshot::subject解析全局与内部子主体。
- 模型观察者入口与Worker向Actor交付前，仅合并相邻Text：最多32事件、64KiB、
  8ms。工具、usage、replay及终态均刷新边界；单个原始大帧保留既有预算。
  取消独立通知生产者，已接收事件继续经原受管观察者排空，保存完整部分正文。
  批次future跨取消通知保留，禁止因select落选丢弃已接收的批内前缀。
- 工具进度只发布进入既有有界展示前缀的增量；前缀饱和后的空变化不制造
  新事件或Snapshot恢复。完整stdout及工具终态仍由原ToolResult路径提交。
- summary与显式historian使用AgentSettings的独立TaskModel路由；所有候选
  使用各自模型预算和同一受管客户端。compression_timeout_ms配置前台摘要
  每候选时限，省略30000毫秒、正整数指定毫秒、null无限等待；Provider阶段
  时限独立生效。父取消及候选超时均等待真实排空，超时按
  生成失败进入显式fallback；取消、授权、预算与协议错误保留类型；完整原文
  及原错误进入既有Journal路径
- `runner/engine.rs`：执行事实、请求快照、上下文准备、摘要提交和终态转换
- `runner/policy.rs`：实时权限和归属检查、授权提问、委派上限及历史访问
- `capability/`：独立agent.capabilities/v1组件、显式成员及唯一有界展开器。
  角色tools与capabilities保留原声明；external_capabilities只预留发现身份。
  扩展register只产生候选，ApproveCapability/RevokeCapability由可信Actor
  发布并等待Journal；capability_grants保存精确内容，恢复只认同定义。
  Prepare按请求冻结来源链和工具代次，Run已见同名工具代次固定；
  ContextBuilt复核来源修订，后续请求仅在新可信批准后接收扩展。
  Role::allows显式要求Selection，不能把仅tools视作完整组选择。
  目录无Coordinator依赖，启动前可装配并经Tools::with_capabilities复用。
  Role.permissions 默认空表，独立约束已选择能力；UpdateRole 提升原权限修订，
  父角色与冻结 ceiling 逐域求交，模型投影发布也复核同一权限修订。
- `permission/`与`components/policy.rs`：统一字段策略、脱敏审计与实际core权限组件，所有Read/Write/Execute/Manage及特殊管理分支均检查。agent→工作区状态→role→用户配置→工具默认，同范围拒绝优先；YOLO仅替代Ask。父角色与冻结ceiling逐域求交。状态复用Snapshot.approval及Journal；控制门面permission_control只授予可信用户，命令声明/解析归组件，TUI只适配。细节见doc/agent/PERMISSIONS.md
- `approval.rs`：保留YOLO和Legacy整份参数JSON正则的持久语义；新字段规则的拒绝先于旧自动批准。策略修订后唤醒有效批准等待，锁后与Lua准备后实时复核；Question保持人工回答
- `command_syntax/`：命令所有者与UI共用的UTF-8词法、解析、用法和补全语法，保留现有ui.command.*协议身份；TUI重导出并保留界面集成测试
- `model.rs`与`model/`：统一事件、Chat Completions与独立Responses传输；共用HTTP连接/超时，Responses以completed/incomplete/failed判终态，工具只在可信completed发布。ModelReplay有界保存独立summary与opaque项，绑定Adapter/Provider/endpoint/model域，Debug隐藏内容；Journal保留必要续写状态。正文投影不允许opaque项恢复被回收原文
- `model/token_estimate.rs`以实际发送字段计数：ASCII/4、中文UTF-8字节/4.5、
  其余Unicode标量×1.5，累计整数权重后取整，每消息另计3；图片独立预算。
  `components/model_calibration.rs`由ModelService代次拥有运行期有界校准，
  成功终态的input/base首样本直用，后续EMA权重0.2；缓存分项已包含在input。
  校准按工具及模态域隔离，兼容前缀使用实际input加校准增量。
  物化格式v2使旧Session重建当前计数，历史usage与费用预留保持原事实。
- `attachments.rs`与`clipboard.rs`：ImageRef/ContentBlock/ToolOutput类型化附件；默认用户状态根，可由宿主注入。HTTP边缘才base64，静态PNG/JPEG/WebP解码受字节/尺寸/像素/分配约束，256MiB/4096项存储上限。显式GC要求调用方提供全部历史与草稿引用；缺失/损坏明确失败，不自动删未加载历史。Linux剪贴板先查询MIME并有界回收子进程，macOS以Swift/AppKit、Windows以PowerShell STA/Forms显式读取PNG；两者未实机验证
- ModelConfig.input_modalities未知时只允许文字；内置Adapter支持图片不等于模型支持，目录分支的ResolvedModel须将有效模态传至OpenRequest.model。CreateTaskWithContent只接受显式用户附件，Scheduler将块保留到用户消息，read的ToolOutput经Worker写入tool消息再传下一轮；图片按瓦片保守计入预算
- ModelConfig.output_limit省略/null默认模型max_output_tokens，能力也未声明时才不发max_tokens；output_reserve独立计算输入预算，默认已声明模型最大输出或4096。ModelEvent.End(ModelFinish)保存reason(stop/length/tool_use/content_filter/error/aborted)和有限长raw_reason，经Worker写入Run.requests[].finish与Message.finish，历史恢复与UI保留原因；日志只固定分类。异常结束保留部分正文、不执行工具、不保存截断摘要。旧Finished与仅[DONE]端点按有无工具推断正常原因，raw_reason为空
- `model_diagnostics.rs`：HTTP响应阶段/流进度/协议终态诊断；source链最多8层，
  错误只输出固定分类与io::ErrorKind，绝不输出原始错误、URL、原始头值或模型正文。
  Chat/Responses每HTTP请求（含重试）生成独立UUID的X-Client-Request-Id；
  响应白名单仅诊断：x-request-id最多128字符ASCII字母数字及-_.，
  经过凭据脱敏后仅以全长`sha256:`摘要记录，保留请求关联；低熵值仍有
  枚举风险，摘要不能作为秘密存储。重复响应头及非法标识忽略。
  Retry-After十进制秒数≤86400，x-ratelimit额度为非负u64、reset≤24h；
  非法值忽略，保持现有重试策略。reqwest的decode=true不等同于压缩错误
- `network_audit/`：独立network.audit/v1与有界元数据存储，公开Client复用宿主Application。
  ModelRequest.audit显式跨core传递身份；Worker绑定真实业务身份，Provider逐attempt追加重试决定。
  required开始保存失败须在HTTP发送前返回NetworkAuditBeforeSend；契约及覆盖边界见doc/agent/NETWORK_AUDIT.md。
- `prompt_cache.rs`：Provider.options的严格缓存策略、持久会话摘要键及供应商用量。
  默认short；未知代理不自动发送专有键或usage选项。缓存不参与权限和预算，
  不隐式预热。UsageDetails为绝对快照，Coordinator逐请求替换后更新Run总量，
  未报告read/write为None；用途与Provider/远端模型隔离，不记录缓存键。
  routing_headers默认false；仅启用且ModelRequest.cache_key存在时，将同一稳定
  project/session/purpose哈希同时用于session-id/thread-id；用途隔离，跨轮与
  重试稳定，采用哈希，避免 Session 数字或随机值；缺少 scope 则省略。
  key_mode独立控制body缓存键，中转透传及cached_tokens才是实际命中核验依据。
  `prompt_cache/responses.rs`的可选responses仅供Responses使用，默认未启用：
  mode为implicit/explicit，ttl为30m/12h，本地断点字段policy为none/stable_prefix。
  explicit必须stable_prefix且存在开头连续system/developer input_text前缀，
  仅在最后文本块增加原生prompt_cache_breakpoint，其余原文、工具与推理序保持。
  与retention none/long或anthropic_control true冲突提前拒绝；显式null与未知字段拒绝。
  保留store:false与原域encrypted_content重放，维持conversation、previous_response_id、
  service_tier及x-codex-turn-state现有边界。2026官方指南的30m/12h缓存写费分别为
  普通输入价1.25x/2.5x，实际按模型价格；配置与[官方引用](../doc/app/PROVIDERS.md#prompt-cache)同步。
- `model_timeouts.rs`：模型timeouts严格配置，connect_ms/response_headers_ms/read_idle_ms分别默认30s/180s/180s，显式null禁用该项，禁止0与不可表示时限；不设置请求总超时，逐块空闲等待重置计时。超时使用ModelTimeout+明确阶段，不把它降成含糊的Model字符串
- `components/model_budget.rs`：独立于实现语言的实际请求配额，普通生成、压缩和独立客户端共用每模型信号量，排队可取消
- `components/provider_budget.rs`：生产聊天与语义能力共用Provider槽。每次permit的取消观察者归短作用域，先唤醒再close，不能让父调用无限wait阻止子Scope排空
- `config/retry.rs`与`components/provider_rules.rs`声明和预编译有序重试规则；HTTP状态/code/message按AND、依次首条命中。`retry_failure.rs`只从受限完整JSON提取错误，HTTP Debug隐藏消息及code。额外attempt沿原观察者admit_retry做后台持久费用准入，任何模型事件后冻结重放；401/403及本地硬错误始终禁止
- `config/retrieval.rs`与`knowledge/`：显式语义Provider协议、持久费用准入、真实HTTP取消、模型/Binding代次隔离；Git 提交只作限量派生档案，项目事实由知识库维护。条件检查只消费结构化外部信号与明确授予的工具，禁止隐式shell/网络/对话判断；用户合同见doc/app/KNOWLEDGE.md
- `knowledge/visibility.rs`：Worker从实际模型投影的配对知识工具结果读取类型化Entry，ContextBuilt通过revision/绑定校验后由Coordinator冻结；搜索前再次按实时授权与完整Entry版本校验可见ID。授权入口显式传递Run ID查询冻结记录，Agent.current为Task ID，不能当Run键。来源类别、note作用域、可见ID在候选截断和远端embedding/rerank前生效。启用knowledge维护时，其费用窗口/token/微货币硬限额须与embedding/rerank一致；默认停用维护不限制检索配置
- `tools.rs`：版本化注册、严格 JSON Schema 子集、工作区锁、文件和进程工具；不隐式使用 shell
- `runner/history.rs`将元数据和Unicode标量正文页分离，每页复核权限、墓碑和版本；
  消息metadata只含block_count，避免正文块绕过分页重复传输。
  `tools.list`只发布当前主体工具目录，`tools.capabilities`解释当前主体的授权边界；
  两者均不发布宿主组件图。分页使用说明见`doc/app/TOOLS.md`。
- `schema.rs`：无方言的内置严格子集及显式Draft 2020-12标准校验。标准路径支持本地$defs/$ref、oneOf和条件组合，递归检查未知关键字与外部引用并拒绝；声明128KiB/64层/4096节点，编译缓存最多16项
- `context.rs`：保守预算、不可变原始消息、完整工具组压缩、来源摘要值与版本、基于原始记录的分片摘要
- `context/interrupted_calls.rs`在普通投影和物化重放中为孤立工具调用补齐
  `Interrupted`回执，并计入请求预算；保留原始Journal、replay及稳定来源身份。
  已有回执保持原样，恢复只生成派生记录，工具执行仍由正常Worker负责。
- `context/materialization*`：默认project以M0/M1与原文坐标重放稳定前缀，
  实时运行数据只在尾部。摘要追加软刷新M1，旧摘要修改/删除/规则/工具/
  模型/预算/来源变化必须重建；普通Pending回收等物化边界，硬预算与删除
  不延后。候选提交复核revision/lease/取消；回收导致可见性变化则重做旧候选。
  缓存仅保存改写片段，不能复制全部原文或按正文/call_id反查来源。
- `context_usage.rs`：冻结输入先保留图片瓦片预算，再按结构字节权重最大余数归因其余总量；分项System/Tools/Baseline/Increment/History/Current/Runtime/Image互斥且合计等于输入。RequestRecord.context_usage缺失为None，供应商usage独立保存；禁止UI另行计数。Current依真实Run及草稿坐标，Runtime依物化结构
- `context_tools.rs`：可信Client::context_tool与模型共用Schema/Actor/实时主体/知识权威；私有agent.context_tools/v1只由可信TUI的/ctx调用，普通组件清单禁止请求。五种ContextTool沿用当前或最新assigned真实任务与Run，不分配假身份；白名单/写权限/CAS/持久确认保留，TUI保持JSON边缘及字面结果
- `context_query.rs`：包含UTC整日的from/to解析；Message.recorded_at_ms仅在原始消息接受边缘写入，纯文本构造与投影不打时间。旧历史未知None且序列化省略，保持旧digest；新任务user消息必须带真实Run
- `inspection.rs`/`runner/inspection.rs`：可信只读检视。Actor只冻结输入，
  使用正常生成共用的工具过滤/runtime/预算；同一project在Actor外执行。
  回收与来源同步仅在副本模拟，前后核对目标/修订/物化代次/角色和工具。
  不生成、不落盘、不分配业务ID；不能用旧请求或空上下文代替投影错误。
- `context/recovery*`：Project/Session/Message/Part/Call稳定来源、分页、pending/applied/rejected投影账本及原文校验；`context/historian.rs`提供有取消的多层生成，`instructions.rs`接收宿主冻结指令，不读取Config或磁盘
- `context/recovery/protection.rs`：ProjectionProtection v1按预算窗口、精确工具名最近调用数与恢复来源生成去重保护集合；owner/slot定位调用，选中即保护整批弧。Config.tool_retention严格接受0..1024整数映射，默认空表；runner的projection_protection为Prepare/Historian共同来源，不扩大ContextBuilder硬预算，也不撤销已applied操作
- `runner/context_tools.rs`/`context_selection.rs`：ctx工具JSON边缘与逐消息实时归属检查；message/tag/start/end/drop均使用稳定消息ID，不把ordinal当tag。范围恢复最多20消息/8192字符，批量drop最多50稳定ID，全组先验来源/授权/墓碑，再原子提交派生账本。本地字面检索返回稳定HistoryHit；当前完整可见源由物化entries和追加尾部确定，摘要/预算摘录不冒充全文
- `journal.rs`：独占锁 JSONL 业务检查点、末行撕裂恢复、中断标记，不自动重放工具。追加与压实均以有界缓冲合并JSON转义片段，显式flush成功后才sync并确认；不能逐片直写文件拖延长历史关闭。组件层将稳定存储权威与可替换Journal策略分离，迁移和最终落盘约束见components/AGENTS.md
- `checkpoint/diagnostics.rs`：仅在`MAGUMU_PERF=1`且DEBUG tracing启用时，
  按sequence观测检查点排队、append墙钟及Actor确认边界，并记录受屏障
  延迟的Worker类别。append包含编码、组件和IO；ack入队与Actor收到
  分列，持久化结果及原确认、事件和取消顺序保持原样。
- `workspace.rs`：规范化路径边界及 Git/Jujutsu 工作区创建
- `lua.rs`：通过共享Application解析已装配的Lua Backend，异步准备受限工厂；不依赖mlua或静态LuaJit。每次工具调用新状态、调用级清理；缺失Backend明确报错，不隐式安装解释器

Lua工具的三秒激活观察等待订阅core生命周期通知，先订阅再读状态；同步C执行隔离后也不以status/yield_now占满宿主线程。取消及超时仍保留真实调用、scope和代码租约，已接受的执行排空后才完成回收
激活观察超时也先退役并排空真实VM与IO作用域，再交还原Language错误；
同步C排空没有硬抢占时限，Faulted清理保留明确错误及代码所有权
RequestRecord.tools以Arc切片共享已冻结工具Schema，Actor/Journal快照克隆
共享原审计定义；wire与JSON仍保留完整列表及原协议身份，显式修改需写时复制

诊断事件使用 tracing，不在库内安装全局 subscriber 或写终端。Run future 及 spawn_local 的模型/摘要任务通过 Instrument 传播 span，事件带稳定 agent/task/run 身份和阶段。日志不包含提示词、消息、工具参数/正文或原始错误字符串；使用 Error::kind() 和 HTTP 状态，未知模型工具名不原样记日志。宿主负责日志文件、级别、脱敏和刷新

## 不变量

Provider凭据仅在首次真实HTTP发送前获取；启动、open、计数及配置查询
仅校验声明。api_key为直接值或argv命令，与api_key_env互斥，省略允许匿名。
同Provider名称、连接地址和完整来源声明在进程内跨Chat/Responses、语义与发现
共享成功值，并发首次串行；环境成功值也冻结，失败允许后续重取。
成功缓存仅驻留内存，重启后重新获取；用户源配置可显式包含直接值。
命令须来自可信配置，argv最多128项、stdout最多16KiB、时限默认10000毫秒，
合法范围1..300000；取消先回收命令再返回Cancelled，获取错误使用CredentialFailure。
秘密表256项/1MiB、来源表256项/2MiB，满额返回RegistryFull并保留旧值，
已有来源仍可复用；长期运行达到上限须重启。已登记值在错误、诊断和审计出口
按最长优先脱敏。字段、分类与信任规则见
[Provider凭据说明](../doc/app/PROVIDERS.md#凭据来源与首次请求)。

权限域统一从Snapshot::execution读取普通轮次、显式任务和内部子域。
父级沿Task.parent或子域parent_run解析，冻结ceiling、交接域和实时角色
逐域求交；普通轮次工具回归须断言成功结果及真实读取正文。

max_steps省略默认Some(32)，null为None无限循环；Worker按可选剩余次数
执行且保持取消边界。新任务默认请求预算继承该值，已有持久预算保持原值；
子域省略/null继承父上限，显式正整数只能收紧，协议携带可选上限。

普通正文通过Command::SendMessage在空闲时创建ConversationTurn，活动Run中进入
FIFO插话；原Scheduler消费Agent队列启动Worker。Snapshot.turns独立保存轮次事实，tasks
只由显式任务入口创建。`Execution` 是两种主体共用的输入、归属和租约记录；
`Run.subject` 明确区分 ConversationTurn、Task 和内部 Subagent。
普通轮次自然结束为 Completed，显式任务继续保留 AwaitingReview 人工验收层。

agent.handoff仅向显式Task发布；Turn、内部子执行及空闲检视隐藏此工具。
执行入口再次核对Run.subject，其他主体返回InvalidTransition并保留拒绝审计；
交接失败回滚只处理仍存在的Task，避免把普通执行ID当作Task索引。

组件提供能力，agent 消费能力，任务拥有执行权，Run 表示单次尝试。任务取消不等于组件退役

只有协调器修改业务状态。预期任务修订号拒绝过期 UI 或 agent 命令。交接等旧 Run 结束后才增加租约并分配新执行者。shutdown 等待已接受执行收尾

模型可见工具是角色和权限过滤后的快照。执行在授权及工作区锁等待后重新检查实时角色、委派上限、任务租约和注册代次。同名新注册不能满足旧快照；动态工具不自动进入任何角色白名单

委派权限不能超过父角色或继承上限。提示词引导行为，实际读写执行管理检查约束能力。公开 Client 是可信用户控制 API，不能直接交给模型任意生成管理命令

压缩永不替换原始历史。用户消息保留原文；系统与角色规则不进摘要；工具配对保持原子；权限从实时状态获取。先对长工具结果做带原始消息索引、结果状态的有界投影，history.read 支持 message_start/message_limit 恢复。摘要不带工具，宿主固定来源范围和摘要值，不用英文标题匹配推断语义正确性。提交前校验上下文版本、来源及预算；自动压缩超时或失败且原投影仍在预算内时继续请求，取消必须传播。成功摘要发布等待原文检查点确认，压缩失败通知按事件顺序立即记录，必须先于后续回复终态可见

最新工具批次，特别是 history.read 的恢复结果，必须先交给模型消费。投影先缩减旧工具历史；若仍超硬预算，再缩减较早助手正文为带来源的摘录，最后才截取最新证据，且不能截成空引用。恢复说明在宿主规则中只写一次。原始消息索引由投影位置计算，不通过重复 call_id/正文查找首个相似消息。不得把预算省略描述成权限阻断；应测试旧历史挤压下最新读取仍完整、超大批次仍有正文及原文始终不变

工具须具备失败原子性或报告部分副作用，不自动重试写入。文件补丁精确比较预期内容。受管路径拒绝遍历和符号链接逃逸；这是合作式进程内边界，不能抵御恶意并发文件系统修改

进程使用 program+args 且需显式授权，输出有界，取消时终止并回收进程树，Unix 用进程组，Windows 用 taskkill。输出留在数据和事件中，不直接写 TUI stdout

Lua工具是可信纯转换，只持有显式输入输出接口，不自动获得文件或网络API。Backend须支持宿主要求的200万指令/2秒/16MiB/危险全局移除/no_stdout；子脚本继承策略。工具prepare在Coordinator外等待，PreparedLua提交前复核取消、Run lease、实时角色与工具代次；注册确认仍等待Journal。后台准备使用独立Pending授权结果，不得混为用户批准或直接阻塞协调器

## 验证

input_queue由Actor裁决FIFO交付、默认LIFO撤回及稳定ID编辑；主Run终态先核销
待发插话，再保留原ID按序转普通轮次。正文及附件完整保留，禁止重复转移。
/task接受省略--的正文，预算仅解析前置选项，空正文/空验收标准拒绝。
btw是core协调器承载的内置可选能力，根btw.enabled默认true，关闭后显式创建
返回ToolUnavailable且零支线请求。创建要求活动主Run，快照与主上下文独立；
读取准入核验宿主内置实现与注册代次，btw.parent仅绑定父会话状态/反馈。
来源墓碑、权限修订及父取消沿真实core作用域传播，父Run结束等待支线回收。

config/roles将RawRole解析到有效Role，Object为保留根，省略extends继承它。
merge按工具/组名称及Rule.id合成；replace从空白开始，false与空集合显式覆盖，
最终disabled_tools/disabled_capabilities在展开后移除，父ceiling继续求交。
保留稀疏声明与来源链；直接编辑AgentSettings.roles后调用sync_role_declarations
重算后代，变更角色转replace声明。角色图最多256项/16层，环与缺父级拒绝。

lsp仅由可信配置装配，经原Tools/core逐次授权，空servers保持零工具/进程。
以落盘UTF-8为准，位置零基UTF-16，结果URI和完成时磁盘摘要都须复核。
优先pull，否则只接同文档版本push；取消/超时退役回收连接，旧排队调用获锁后
重验retired。fs.read定位在阻塞池整段扫描，缓存仅保存16文件×128行首坐标，
按文件身份/长度/mtime/ctime失效，逐次路径授权和读取后路径复核继续执行。

恢复投影只改变模型视图：允许旧用户正文经显式操作退出视图，用户原文仍永久保存在Journal检查点。Prepare和摘要发布等原文检查点确认后重建，不能以stamp成功宣称净省token；刚恢复保护只在完整响应后消费。回收不删除工具弧，原文身份不以正文/call_id/ordinal猜测。SourceRef按默认worktree域生成，宿主可预设显式ProjectIdentity；跨项目知识共享不由该域自动授予

ctx工具须列入角色白名单，命名由宿主保留。Historian生成在Actor外等待，发布在单写者检查来源revision/generation/digest/闭合工具弧/预算，候选和对应pending操作原子提交；默认不启动付费后台。显式/rebuild清空派生投影并失效在途代次，但不改原文或稳定来源

自动压缩与显式Historian在生成前共用compression_sources的连续闭合后缀：排除最后一个含墓碑的工具组及此前历史，剩余范围保留绝对ordinal与原始digest。空范围自动压缩返回None，显式计划返回SourceDeleted；不能只在发布阶段拒绝墓碑。本地search先用locate验证来源，与expand统一拒绝墓碑和变更来源，包含未装配knowledge的ctx_search路径

非零起点摘要之前保留的历史与摘要之后的历史共用预算降级；投影逐项绑定绝对ordinal，宿主规则、摘要与层说明没有原始ordinal且不参与历史降级。不能用摘要后的位置偏移屏蔽摘要前的长助手正文或工具结果

运行 `cargo test -p magumu_agent`、工作区严格 Clippy 和 app PTY 测试。测试使用脚本模型及本地回环 HTTP，不在缺少明确用户配置时请求付费模型。保持配置严格，准确描述输出限制、合作式取消与恢复行为
