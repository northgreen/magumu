# 概念与术语

读者：第一次阅读深度文档的人。这里给每个词一个可操作的定义，并指向展开它的文档。
顺序按“组合 → 最小循环 → 外围执行 → 模型 → 上下文 → 存储 → 来源”排列。
术语基准：2026-12-03。源码所有者见 [REPO_MAP.md](REPO_MAP.md)，专题文档继续使用现有 `doc/` 路径。

## 组合与生命周期

| 术语 | 含义 | 展开 |
|---|---|---|
| `Application` | 宿主组合根，共享 `Runtime`、执行器和目录；克隆句柄共享同一组权威 | [host/README.md](../../host/README.md) |
| `Runtime` | 组合内核，管理组件插入、退役、修订、静止与关闭 | [core/README.md](../../core/README.md) |
| `Component` | 不可变 `ComponentSpec` 加工厂；每次激活创建新的 `Activation` | [core/README.md](../../core/README.md) |
| `Activation` | 组件的一次具体激活，持有自己的状态并返回 `Step` | [core/README.md](../../core/README.md) |
| `Context` | 激活可用的受管能力：`effect`、`provide`、`call`、`spawn`、`isolate`、`intercept` | [core/README.md](../../core/README.md) |
| `Effect` / `Undo` | 成功副作用及其逆操作；只读结果用 `Effect::read` | [core/README.md](../../core/README.md) |
| `Scope` | 一次调用或一段工作的资源记账域；关闭时排空并释放租约 | [host/README.md](../../host/README.md) |
| `Contract` | 跨语言接口的命名空间、名称、主版本、类型表和方法签名；带 SHA-256 指纹 | [compat/README.md](../../compat/README.md) |
| `Object` | 受管对象句柄，绑定真实 owner 和 origin；调用经 Scope 记账 | [host/README.md](../../host/README.md) |
| `Generation` | 注册或激活代次；同名新注册产生新代次，旧快照保持原绑定 | [orchestration/AGENTS.md](../../orchestration/AGENTS.md) |
| `Owner` / `Origin` | owner 持有代码存活与执行责任；origin 标识最初签发者 | [host/README.md](../../host/README.md) |
| `Cutover` | 候选先在隔离域验证，成功后再原子切换服务发现 | [host/README.md](../../host/README.md) |
| `Realm` | 隔离的解析域，用于候选试运行；父视图保持不变 | [core/README.md](../../core/README.md) |

## 最小执行循环

以下类型归 `magumu_agent`，与任务和磁盘持久化策略分开。

| 术语 | 含义 |
|---|---|
| `Loop` | 通过受管服务执行模型与工具循环，接收 Input/Services/Control 并返回 Outcome |
| `ExecutionId` | 一次内核执行的身份，由外围映射到实际业务 Run |
| `TurnSource` | 接收已确认 Cursor，提供下一份 PreparedTurn 或结束决定的受管能力 |
| `PreparedTurn` | 冻结的模型请求、模型能力和工具绑定，携带批次执行约束 |
| `ToolExecutor` | 工具准备与执行能力；内核通过绑定调用，外围提供授权策略 |
| `Facts` | 事实记录与确认能力；四类事实为 RequestPrepared、ModelCompleted、ToolBatchCompleted、Drained |
| `Sequence` / `Receipt` | owner/epoch/execution 范围内的事实序号，以及实际确认上界 |
| `Events` | Waiting、Delta、Progress 等瞬时观察反馈，与事实存储分开 |
| `Control` | 显式停止新准入或强取消；已接受工作沿 Scope 排空 |
| `MemorySession` | 独立内存消息与事实确认实现，可直接装配 Loop |

请求确认后调用模型，助手确认后准入工具，工具原序配对并确认后准备下一轮。
Scope 排空形成 Drained，业务完成由外围终态确认决定。
接口入口见 [agent/AGENTS.md](../../agent/AGENTS.md)。

## Agent 与任务

本节业务类型与策略归 `magumu_orchestration`。

| 术语 | 含义 | 展开 |
|---|---|---|
| Agent | 选择角色、模型、工作区和独立会话的业务执行者 | [orchestration/AGENTS.md](../../orchestration/AGENTS.md) |
| Session | agent 的长期对话容器，保存原始消息和会话状态 | [doc/agent/PROTOCOL.md](../agent/PROTOCOL.md) |
| `ConversationTurn` | 普通正文的一次执行主体；空闲时创建，忙时排队为插话 | [orchestration/AGENTS.md](../../orchestration/AGENTS.md) |
| Task | 显式任务，带目标、验收说明、依赖、执行者和修订号 | [doc/agent/TASKS.md](../agent/TASKS.md) |
| Run | 一次业务执行尝试，记录提示词、工具快照、文本、用量和终态 | [orchestration/AGENTS.md](../../orchestration/AGENTS.md) |
| Lease | 执行权租约；旧 Run 排空后转移给新执行者 | [orchestration/AGENTS.md](../../orchestration/AGENTS.md) |
| `ExecutionSubject` | Run 的三种主体：会话轮次、显式 Task、内部子域 | [doc/agent/PROTOCOL.md](../agent/PROTOCOL.md) |
| Role | 角色声明：模型、工具白名单、能力组、权限上限和提示词 | [doc/app/CONFIGURATION.md](../app/CONFIGURATION.md) |
| Permission | 工具动作的四类能力：Read、Write、Execute、Manage | [doc/agent/PERMISSIONS.md](../agent/PERMISSIONS.md) |
| Rule | 工具领域声明的数据合同；外围按工具、effect 和类型化字段条件求值 | [doc/agent/PERMISSIONS.md](../agent/PERMISSIONS.md) |
| Capability | 角色可选择的工具组或扩展能力目录；与单次授权分离 | [doc/agent/CAPABILITIES.md](../agent/CAPABILITIES.md) |
| Approval | 运行时向用户发起的授权询问；YOLO 只跳过询问 | [doc/agent/PERMISSIONS.md](../agent/PERMISSIONS.md) |
| Mailbox | 有结构的 agent 间消息，作为数据进入下一轮上下文 | [orchestration/AGENTS.md](../../orchestration/AGENTS.md) |
| Actor | Snapshot、审批、lease/revision、预算及候选提交的唯一业务写者 | [orchestration/AGENTS.md](../../orchestration/AGENTS.md) |

## 模型与 Provider

中立模型服务、HTTP 传输与 Model/Provider 设置归 `magumu_model`；
应用模型协议与业务身份映射由 `magumu_orchestration` 桥承接。

| 术语 | 含义 | 展开 |
|---|---|---|
| Provider | 一次连接策略：地址、鉴权、超时、重试、配额和缓存策略 | [doc/app/PROVIDERS.md](../app/PROVIDERS.md) |
| Model | 远端模型身份与预算：上下文、输出、模态、推理等级 | [doc/app/MODELS.md](../app/MODELS.md) |
| Adapter | 把统一 `ModelRequest` 映射到供应商协议的组件 | [doc/app/PROVIDERS.md](../app/PROVIDERS.md) |
| API type | Adapter 的版本化接口身份，形如 `api.adapter_<hex>/v8` | [doc/app/PROVIDERS.md](../app/PROVIDERS.md) |
| Descriptor | Adapter 自描述：capabilities、options Schema、parameters Schema | [doc/app/PROVIDERS.md](../app/PROVIDERS.md) |
| `ModelEvent` | 中立生成事件流；外围桥保持已有应用事件与结束原因的完整投影 | [model/AGENTS.md](../../model/AGENTS.md) |
| Prompt cache | 客户端缓存标记与供应商侧缓存；命中率以实际 usage 为准 | [doc/app/PROVIDERS.md](../app/PROVIDERS.md) |
| Provider budget | 每 Provider 的并发槽与费用准入；与模型预算独立 | [doc/app/PROVIDERS.md](../app/PROVIDERS.md) |
| `Admission` | 首次与重试尝试的显式准入能力，由外围执行预算及业务校验 | [model/AGENTS.md](../../model/AGENTS.md) |
| `AuditLink` | 有界标量与 TaggedId 构成的中立审计关联，由外围映射 Run 主体 | [model/AGENTS.md](../../model/AGENTS.md) |

## 工具合同与运行实现

| 术语 | 含义 | 展开 |
|---|---|---|
| `ToolSpec` | 工具输入、输出、权限与默认规则声明，归 tools-provider | [tools-provider/AGENTS.md](../../tools-provider/AGENTS.md) |
| 工具合同 | 默认 feature 提供的数据和受管能力声明，供外围与模块共同使用 | [tools-provider/AGENTS.md](../../tools-provider/AGENTS.md) |
| `runtime` | tools-provider 的实现 feature，装配文件、进程、附件、LSP 与 Lua 工具 | [tools-provider/AGENTS.md](../../tools-provider/AGENTS.md) |
| `PathValue` | compat 拥有的原生路径合同，保留字节或 UTF-16 并明确校验平台 | [ARCHITECTURE.md](ARCHITECTURE.md) |

## 上下文与压缩

上下文策略、历史来源和候选提交属于外围编排，最小 Loop 只消费准备结果。

| 术语 | 含义 | 展开 |
|---|---|---|
| Projection | 送给模型的有界视图，由稳定前缀和当前输入组成 | [doc/agent/CONTEXT.md](../agent/CONTEXT.md) |
| Materialization | 把原始消息按预算和回收账本重放成投影的过程 | [doc/agent/CONTEXT.md](../agent/CONTEXT.md) |
| M0 / M1 | 初始物化与增量更新两层；来源变化触发重建 | [doc/agent/CONTEXT.md](../agent/CONTEXT.md) |
| Compression | 在模型投影中以带来源摘要替换较早正文；原文继续保留 | [doc/agent/CONTEXT.md](../agent/CONTEXT.md) |
| Historian | 显式或后台摘要生成者；提交前核对来源和预算 | [doc/agent/CONTEXT.md](../agent/CONTEXT.md) |
| Recovery | 从稳定消息身份恢复退投影正文的机制 | [doc/agent/CONTEXT.md](../agent/CONTEXT.md) |
| `ctx_reduce` / `ctx_expand` | 请求回收投影、按身份恢复原文的上下文工具 | [doc/app/TOOLS.md](../app/TOOLS.md) |
| `RequestRecord` | 每次模型请求的提示词、工具快照、上下文用量和终态 | [doc/agent/PROTOCOL.md](../agent/PROTOCOL.md) |

## 持久化与知识

| 术语 | 含义 | 展开 |
|---|---|---|
| Journal | 外围拥有的 JSONL 业务日志，以检查点确认持久化并支持末行撕裂恢复 | [orchestration/AGENTS.md](../../orchestration/AGENTS.md) |
| Snapshot | 协调器当前内存事实的快照，用于订阅者补齐和恢复 | [doc/agent/PROTOCOL.md](../agent/PROTOCOL.md) |
| Attachment | 图片或工具输出的受管附件，按引用、摘要和上限存储 | [doc/app/IMAGES.md](../app/IMAGES.md) |
| Knowledge fact | 有来源、可检索的项目事实，经事务发布 | [doc/app/KNOWLEDGE.md](../app/KNOWLEDGE.md) |
| Note / Primer | 带作用域的笔记与首次读取提示；不等同于事实 | [doc/app/KNOWLEDGE.md](../app/KNOWLEDGE.md) |
| 维护任务 | 默认关闭的后台去重、核实、摘要和过期任务 | [doc/app/KNOWLEDGE.md](../app/KNOWLEDGE.md) |

## 来源、指令与格式

| 术语 | 含义 | 展开 |
|---|---|---|
| Project source | 工作区内的配置、指令、技能和预设来源；装配前经信任审查 | [doc/app/CONFIGURATION.md](../app/CONFIGURATION.md) |
| Instruction | 来源文档、角色提示词和模型层组成的指令栈；内置资源位于 orchestration/prompts/ | [doc/app/MODEL_PROMPTS.md](../app/MODEL_PROMPTS.md) |
| Skill | 按需加载的技能目录，含元数据和参数 | [doc/app/SKILLS.md](../app/SKILLS.md) |
| Preset | 可复用的提示词或角色起点，放在 `presets/` | [doc/app/PROMPT_PRESETS.md](../app/PROMPT_PRESETS.md) |
| Document format | 指令、技能和预设可选的文件格式，由 `document-formats` 解释 | [document-formats/README.md](../../document-formats/README.md) |
| AmbiguousFormat | 同一入口存在多个候选格式时的明确错误 | [document-formats/README.md](../../document-formats/README.md) |

## 配置与协议

| 术语 | 含义 | 展开 |
|---|---|---|
| JSONC | 允许行块注释和尾随逗号的用户配置文本；严格拒绝重复键 | [doc/app/CONFIGURATION.md](../app/CONFIGURATION.md) |
| `ParsedDocument` | 配置文本边界，统一处理 JSONC、重复键和严格入口 | [config/README.md](../../config/README.md) |
| Definition | 一个配置段的 Schema、字段说明、默认值和示例 | [config/README.md](../../config/README.md) |
| `Config` | app 聚合的完整应用设置，各领域类型提供唯一字段及 Schema 声明 | [ARCHITECTURE.md](ARCHITECTURE.md#5-config-与-schema) |
| Reader / Binder | 宿主签发的单段配置读取与绑定句柄 | [config/README.md](../../config/README.md) |
| Wire DTO | 跨语言传输的固定字段结构，由 `wire_struct!` 生成 | [doc/agent/PROTOCOL.md](../agent/PROTOCOL.md) |
| PortableValue | 可跨 ABI 传输的值证明；普通 JSON 只作为 Data | [doc/compat/PORTABLE.md](../compat/PORTABLE.md) |
| MessagePack ABI v2 | 原生模块的稳定二进制消息格式 | [doc/compat-native/WIRE.md](../compat-native/WIRE.md) |
| Component target | 动态组件的装配目标：Assembly、Backend、Adapter、Model、Context、Tool、Service | [doc/app/components/OPENNESS.md](../app/components/OPENNESS.md) |

## 审计与信任

| 术语 | 含义 | 展开 |
|---|---|---|
| Trust review | 项目来源装配前的三选择批准：仅本次、记住 worktree、保持受限 | [doc/app/CONFIGURATION.md](../app/CONFIGURATION.md) |
| Network audit | 每次真实 HTTP 的脱敏生命周期记录；内容采集默认关闭 | [doc/agent/NETWORK_AUDIT.md](../agent/NETWORK_AUDIT.md) |
| Full-product approval | 授予动态组件全产品接口的显式批准 | [doc/app/components/OPENNESS.md](../app/components/OPENNESS.md) |
| Code lease | 模块代码的存活租约；卸载等待真实排空 | [doc/compat-native/WIRE.md](../compat-native/WIRE.md) |
| Redaction | 日志、审计和错误出口的敏感值遮蔽 | [doc/app/PROVIDERS.md](../app/PROVIDERS.md) |

TODO：模型与工具受管桥、Config 最终接线在源码冻结后按
[架构边界](ARCHITECTURE.md) 复核，保留已发布应用协议身份。
