# 系统架构

读者：已经运行应用，准备理解执行链或做跨目录改动的人。
本文说明各层拥有的状态、一次执行的确认边界和扩展位置。
术语见 [CONCEPTS.md](CONCEPTS.md)，完整 32 包清单见 [REPO_MAP.md](REPO_MAP.md)。

## 1. 分层与所有者

Magumu 将最小执行循环与应用策略分开。组件通过同一个
`composition_host::Application` 装配，调用沿 core 的作用域、所有权和代次管理执行。

| 层 | 目录 / 包 | 拥有的职责 |
|---|---|---|
| 组合内核 | `core/` / `core` | 组件激活、Context、Effect/Undo、Scope、代次和清理 |
| 契约与配置基础 | `compat/`、`compat-macros/`、`config/` | 可移植值、接口生成、受管对象、PathValue、严格 JSONC 和 Schema 基础设施 |
| 宿主 | `host/` / `composition_host` | Application、装配、调用作用域和所有权权威 |
| 部署后端 | `compat-native/`、`compat-lua/`、`language-lua/` | C ABI、代码租约与 Lua 语言后端 |
| 最小执行内核 | `agent/` / `magumu_agent` | 消息、调用、模型事件、Loop、Facts、取消与 MemorySession |
| 外围编排 | `orchestration/` / `magumu_orchestration` | 任务、角色、权限求值、审批、调度、上下文、历史、Actor 与共享进程资源关联 |
| 模型领域 | `model/` / `magumu_model` | 中立受管模型、同步计算与校准、Provider/Model 设置、目录、凭据、HTTP 编解码和网络审计 |
| 工具领域 | `tools-provider/` / `magumu_tools_provider` | 默认工具合同；runtime 下的文件、进程、附件、LSP 与 Lua 实现 |
| 独立业务组件 | `knowledge/`、`mcp/`、`acp/`、`vcs-provider/` 等 | 知识存储、协议边缘与可替换服务 |
| 界面 | `tui/` / `magumu_tui` | Buffer/Window/Tab、主题、平台剪贴板、按键与渲染 |
| 应用 | `app/` / `magumu` | CLI、完整 Config、来源信任、日志、最终装配和关闭 |

核心依赖方向：

```mermaid
flowchart TD
    app --> tui
    app --> orchestration
    app --> model
    app --> tools[tools-provider]
    tui --> orchestration
    orchestration --> agent
    orchestration --> model
    orchestration --> tools
    orchestration --> knowledge
    model --> agent
    tools --> agent
```

箭头从消费者指向依赖。图中省略各层对 core/compat/host/config 等基础设施的直接依赖。
`agent` 保持独立于任务、权限、磁盘历史和供应商实现；`model` 保持独立于
`orchestration`、`tools-provider` 和 `knowledge`。`knowledge` 独立于 `agent`，
工具展示器以 compat 契约接收展示数据。TUI 的图形进程边界使用 `diagram-protocol`。
实际依赖清单以各包 `Cargo.toml` 为准。

## 2. 最小执行循环

`Loop::run(Input, Services, Control)` 返回 `Outcome`。服务由外围签发，
调用使用宏生成的受管接口：

- `TurnSource` 根据 `Cursor` 准备 `PreparedTurn`，或结束执行；候选、预算和重准备策略归外围。
- `Model` 消费中立请求并产生模型事件；工具定义与内容使用内核数据类型。
- `ToolExecutor` 准备调用并执行，携带固定工具代次及并行约束。
- `Facts` 记录事实并返回 `Sequence`，确认操作返回实际确认上界 `Receipt`。
- `Events` 承载等待、增量和进度反馈；`Control` 区分停止新准入与强取消。

循环的四类事实为 `RequestPrepared`、`ModelCompleted`、`ToolBatchCompleted`、`Drained`。
等待、正文增量和进度属于瞬时事件。事实键相同且内容相同的写入幂等；内容冲突显式失败。
序号验证覆盖 owner、epoch、execution 和真实签发范围。

执行顺序具有明确屏障：

1. 请求事实确认后调用模型。
2. 助手输出及调用确认后准入工具。
3. 工具全部排空，按原调用顺序形成配对结果并确认后，准备下一轮。
4. 执行 Scope 排空后记录 `Drained`；外围确认业务终态后对外完成。

任一实际调用工具要求串行，整批采用串行模式。异常模型终态保留部分正文与调用，
工具准入停止并留下拒绝回执。存储失败阻止后续准入，显式错误保留失败序号；
已开始写入由 owner 排空。恢复依靠已确认事实，工具副作用重放需要显式决策。

`MemorySession` 提供独立内存消息与事实确认实现，可直接装配最小循环：

```sh
cargo run -p magumu_agent --example memory
```

## 3. 外围 Actor 与一次应用执行

`orchestration` 将应用身份、上下文和持久化接到内核服务。
Actor 独占 Snapshot、审批、lease/revision、预算及候选提交；上下文构建、摘要和知识工作在 Actor 外执行。

```mermaid
flowchart TD
    ui[TUI / CLI] --> client[Client]
    client --> actor[Actor]
    actor --> worker[调度与 Worker]
    worker --> kernel[agent::Loop]
    kernel --> turns[TurnSource：准备下一轮]
    kernel --> model[模型受管服务]
    kernel --> tools[工具受管执行]
    kernel --> events[Events：瞬时反馈]
    kernel --> facts[Facts：记录与确认]
    facts --> actor
    actor --> journal[Journal 检查点]
    journal --> receipt[确认 Receipt]
    receipt --> facts
    actor --> snapshot[Snapshot]
```

普通输入在空闲时创建 `ConversationTurn`，忙时进入 FIFO 插话队列。
显式 Task 另有目标、依赖和人工验收状态。Run 表示一次业务尝试，
`ExecutionId` 表示内核执行身份，两者由外围映射。

模型准备冻结角色、工具代次、上下文来源和预算。工具在授权等待及工作区锁之后，
再次核验实时权限、父 ceiling、lease 和注册代次；Lua 准备完成后也执行复核。
交接等待旧执行排空后转移租约。子回答等待外围终态 Receipt；完成路径避免等待自身。
Journal 保持单写者，检查点确认构成持久化边界。

## 4. 模型与工具边界

### 模型

`model/src/service.rs` 提供受管 `Factory`、`Admission` 和 `Bindings`。
工厂持有共享 HTTP 连接与 Provider 并发槽；首次及重试尝试携带显式准入能力。
`AuditLink` 使用有界标量与 `TaggedId`，业务 Run/Task/子域身份由外围映射。
HTTP 编码处读取获授的附件能力，凭据成功值缓存在有界内存。

`orchestration/src/model_bridge/service.rs` 调用 Factory，投影旧请求、Observer、取消与错误；
Adapter 桥连接旧应用合同与中立服务。费用准入和业务身份归外围，传输、重试与审计执行归 model。
`agent.model_request/v3`、`api.model_client/v6`及Adapter/v8保持各自合同；
`agent.error/v9`表达请求插话，内核`agent.kernel.failure_kind/v2`区分
当前请求中断与执行取消。源码包名与协议命名空间分别管理。

`model/src/calculation.rs` 提供同步 `input`、`weights`、`text_tokens` 与 `Snapshot`；
`calculation/calibration.rs` 唯一实现实际输入用量校准，状态随模型服务代次释放。
外围 `model_bridge/token_estimate` 只适配旧 DTO 并持有领域快照，
`components/model_calibration` 只将 Usage 和终态转换为领域 Sample。同步计算无需打开传输，
外围避免复制计数算法、校准算法与快照结构。

### 工具

`tools-provider` 默认只提供数据和能力合同。`ToolSpec`、默认 `Rule`、
文件错误、LSP/VCS 声明由工具领域拥有；策略匹配及审批裁决由外围拥有。
开启 `runtime` 才装配文件、进程、附件、LSP 与 Lua 运行实现。

`tools-provider/src/hosting.rs` 提供 `Factory`、固定代次 `Binding` 和
LSP 生命周期合同。`app/src/tool_runtime.rs` 装配唯一附件存储和 runtime 工厂，
外围 `tools/provider` 将授权后的调用投影为受限能力，TUI 负责平台剪贴板读取。
原生路径采用 `compat::path::PathValue`，保留原生字节或 UTF-16；异平台表达失败明确拒绝。

### LSP 共享进程

LSP 协议、文档版本、诊断缓存与真实进程操作归 `tools-provider/src/runtime/lsp/`。
外围 `orchestration/src/lsp/state.rs` 创建应用级 `lsp.owner` root Scope，
发布长期记账能力并持有跨 Run 复用的会话。工具关闭依次终止进程树、读取终态 CPU、
等待真实 reap，再核销登记；外围随后关闭 root Scope。Run 结束只释放观测关联。

外围 `resources/session_ledger` 保存 owner、PID 与出生身份，以及各 Run 的 CPU 基线和观测。
关联后按累计 CPU 差值投影；release 冻结该 Run 的 CPU 与完整性，RSS 只显示活动关联。
`session_sampling` 用同一 gate 串行化采样读取、成功提交及 associate/release 边界，
提交时复核 revision 和出生身份；冲突有界重采样，耗尽返回 `InvalidOperation`，退役返回 `Closed`。
`session_bridge` 经同一应用的 core 接口调用资源服务。核销只匹配登记时捕获的 PID 与出生身份，
异步返回后的本地删除也复核身份，避免旧 finish 删除复用 PID 的新登记。

## 5. Config 与 Schema

完整 `Config` 位于 `app/src/configuration/application.rs`，聚合各领域设置。
字段、默认值、中文说明和 Schema 由领域类型唯一声明，app Catalog 挂载同一来源。
`AgentSettings` 只承载外围执行策略；模型/Provider 声明归 model，工具合同归
tools-provider，主题与剪贴板归 TUI，文档格式设置归 document-reader。
外围保留的旧配置类型承担 wire 投影，Schema、默认值与校验委托领域所有者。

用户应用与 Keymap 使用无版本 JSONC，支持行块注释和尾随逗号；
严格拒绝重复键、未知字段、非法 null、根 `version` 和 `Provider.adapter_version`。
机器发布物、HTTP 与 ABI 保持严格 JSON。配置来源路径在分层和绑定后继续保留。

## 6. 部署与关闭

主应用保留主线程 Tokio 与 `LocalSet`，Application 所有者、core 协调器及
UI、Buffer、Frame 留在主域。`compat::WorkerPool` 另建固定 OS 线程，每个
worker 拥有自己的 LocalSet 和本地执行器；!Send 对象在所属域构造和释放。
发送工厂与拥有型值跨域，服务发现、授权、生命周期和回执仍归同一个 core。

多个 Agent 的 Loop 按身份共享固定工作域，同一 Agent 的后续 Run 复用域；
Coordinator、Actor 和 Journal 保留原单写者。模型按实际 caller 和 Provider
身份选择域，同 Provider 在各域复用 Factory。全局 quota、凭据和校准状态
继续共享；连接身份缓存的 256 项/16MiB 限额仅覆盖 key 与条目元数据。
pending 条目保留去重，满载且缺少可逐出项时返回 `Busy`。

共享 `ComputePool` 固定创建时的 Tokio Handle，跨域复用同一个有界阻塞
执行池；离线构造在首次提交时绑定。文件扫描、图片处理和 Markdown 围栏
提取通过拥有型输入共享预算，组件副作用仍走受管能力。计算许可由真实
闭包持有至结束，观察者取消只释放等待；这里的调度采用协作边界。

Mermaid 布局继续在独立 `magumu-diagram-worker` 中运行并受进程硬限制，
ACP 外部后端经独立 stdio 子进程接入。原生/Lua 的既有线程隔离保持原样。
动态原生模块经稳定 C ABI 加载，卸载须等待代码租约和执行域安全退出。

MCP、VCS、文档格式与双部署示例各使用一个业务 rlib，加同包 `module.rs` cdylib example。
`composition_native` 只列为这些包的 dev-dependency。动态产物名称及 `modules/` 安装位置保持固定。
内部 `app/distribution.json` 使用 format 2 与 `build_targets` 选择真实目标，
发布 `release-manifest.json` 使用 format 1，只包含发布所需投影。
具体命令见 [仓库地图](REPO_MAP.md#动态构建目标)。

ApplicationRoot 拥有应用关闭权。关闭按以下顺序推进：

1. 取消根业务并接管尚在执行的配置事务，停止新业务准入。
2. 退役所有权树并等待已接受调用、回执和检查点清理，再关闭 core 与主 executor。
3. 关闭共享 compute 准入，等待已接受闭包真实结束。
4. 关闭 worker 并 join，待线程与 TLS 析构完成后释放最终代码 guard。

清理故障保持 Faulted 和原错误，相关执行域与代码保活继续保留。
worker 根入口停止后，已受理票据、私有调用链延续和清理仍可推进。
业务 Journal、知识 SQLite、附件、网络审计和诊断日志分别遵守各自清理规则。

存活对象固定在创建域，换域采用重建或组件替换。统一 core 服务槽的 cutover
可跨域更新代理；`Publication::stage_local` 只接受注册线程提交，跨 worker
明确拒绝。完整装配步骤见 [固定工作域装配](../compat/PORTABLE.md#固定工作域装配)，
预算字段见 [多线程执行预算](../app/CONFIGURATION.md#多线程执行预算)。

## 7. 改动与验证入口

| 改动 | 所有者与入口 |
|---|---|
| 循环、配对、事实确认 | `agent/src/`、[agent/AGENTS.md](../../agent/AGENTS.md) |
| 任务、权限、上下文、历史、共享进程资源 | `orchestration/src/`、[orchestration/AGENTS.md](../../orchestration/AGENTS.md) |
| 模型传输、Provider、同步计算与校准 | `model/src/`、[model/AGENTS.md](../../model/AGENTS.md) |
| 工具合同与实现 | `tools-provider/src/`、[tools-provider/AGENTS.md](../../tools-provider/AGENTS.md) |
| 配置聚合和来源 | `app/src/configuration/`、`app/src/sources/` |
| 主题、剪贴板、窗口与按键 | `tui/src/configuration/`、`tui/src/clipboard.rs`、`tui/src/framework/` |
| 业务 wire | `orchestration/src/protocol/`、[doc/agent/PROTOCOL.md](../agent/PROTOCOL.md) |
| C ABI | `compat-native/src/`、[WIRE.md](../compat-native/WIRE.md) |

领域 AGENTS 列出具体 Cargo 入口。同步计算及 DTO 一致性见 model 单元测试、
外围 `model_bridge::dto_tests` 和 `components::model::calibration`；模型准入与审计见
model 集成测试和外围 `model_bridge::after_send_tests`。
工具默认合同须独立检查，runtime 另测；LSP 协议及真实回收见 tools-provider 的 `lsp` 集成测试，
CPU 基线、release 冻结、采样并发和出生身份见外围 `resources::session` 单元测试。
最终仍须用隔离本地服务验证 LSP 跨 Run 复用与应用关闭后的进程回收；单元测试与源码核对各有独立边界。
配置验证覆盖 JSONC 严格解析、Config/Catalog/Reader/Schema 同源，wire 验证覆盖 typed_protocol/page_wire。
所有入口以实际执行结果作为验收依据，构建由主线程按共享 target 与统一锁协调。

专题文档继续位于 `doc/agent/`、`doc/app/` 和 `doc/tui/`。
包名及源码位置按本页与仓库地图定位，公开协议身份以源码宏声明为准。
