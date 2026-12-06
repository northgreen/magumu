# 外围执行与编排

包名 `magumu_orchestration`，Rust 2024。协调器保持单写者，Run内核在
应用配置的固定Worker域按Agent身份分片，多个Run共享同一线程预算。
模型、工具和回调沿原core接口进入各自归属域，业务权威和Journal保持原顺序。
所有域共享同一 `composition_host::Application` 的身份及生命周期。
最小执行内核见 `../agent/AGENTS.md`。

## 所有权

- `types`、`coordinator`、`dispatch`、`scheduler`：Agent/Session/Task/Run、命令、队列、依赖、修订与执行租约。
- `task_management`、`task_commands`、`task_review`、`task_tools`：显式任务开始门控、等价拆分、影子参考、祖先权限、独立审查与明确停止；预算沿父任务和审查绑定守恒。
- `runner/kernel_adapter/turns`、`tools`：任务续写和退出工具的批次独占准入；批次执行、工具回执配对及排空交给最小内核。
- `runner/`：应用 Worker、内核服务适配、事实接收与业务终态提交。
- `permission/`、`approval`、`capability/`：实时策略、审批、父 ceiling、工具选择与可信候选发布。
- `context/`、`instructions`、`runtime_prompt`、`prompts/`：投影、物化、压缩、恢复与提示词资源。
- `journal`、`checkpoint/`：原始业务历史、检查点确认和单写者持久化。
- `model_bridge/`、`components/`、`protocol/`：旧应用接口与中立模型/工具服务的受管桥及 wire 投影。
- `lsp/state.rs`：跨 Run 的 LSP 会话、应用级 root Scope 与长期记账能力。
- `resources/session_ledger`、`session_sampling`、`session_processes`、`session_bridge`：共享进程出生身份、Run 观测关联与受管资源接口。
- `config/`：角色、调度与上下文策略等外围字段；完整应用 Config 由 app 聚合。

依赖方向为 agent/model/tools-provider/knowledge/host/config。
禁止引入 MCP/ACP 协议实现或 reqwest/image/base64/httpdate 生产依赖。
模型 HTTP、凭据和 Provider/Model 设置唯一声明归 model；工具默认规则及运行实现归 tools-provider。
主题与平台剪贴板归 TUI。

## Actor 与执行屏障

Actor 独占 Snapshot、审批、lease/revision、预算和候选提交。
上下文构建、摘要、知识检索、Lua 准备及模型等待在 Actor 外执行。
候选提交重新验证来源、修订、租约与取消状态。

拥有型请求转换、冻结请求复制、上下文物化与校准后的重算使用Application共享计算池。
输入按String及Vec的分配容量、JSON树节点计费；只移动拥有型数据，业务Rc句柄留在原域。
计算准入与执行错误经Error::Compute保留Busy、Closed、PayloadTooLarge及Failed分类。
请求转换完成后先核对取消状态，再绑定模型与工具；候选大对象的释放随计算任务完成。
内核Adapter在计算域预备本次运行的发布契约，随Adapter持有和释放，模型与工具对象
每轮独立创建。TurnSource返回值在计算域编码，继续使用原公开契约与受管发布路径；
工具定义与冻结请求副本在同次计算中复制，主域只绑定当轮代次及串行元数据。
工具目录查询返回拥有型声明后，在共享计算池完整校验默认规则及输入输出Schema，
完成后再关闭查询Scope；查询仍逐次检查提供者状态。Prepared构造投影输入时的复制
亦在计算池执行，返回原Prepared后继续原修订核对与ContextBuilt提交顺序。
工具就绪检查比较目录已冻结的完整契约指纹，复用描述且保留原就绪检查流程。
请求用量归因随拥有型Prepared在计算池执行，完成后继续原压缩及硬预算判断。

内核 Loop 通过外围实现的 TurnSource/Facts/Events 接入业务。
请求事实持久确认后准入模型，助手事实确认后准入工具，工具批次全部排空、原序配对并确认后才准备下一轮。
Scope 排空后接收 Drained，业务终态检查点确认后对外完成。子回答等待终态 Receipt，完成链避免自等待。
存储失败停止后续准入，已开始写入由 owner 排空；恢复时保留原始事实并禁止自动重放工具。

Journal保留完整JSONL检查点格式。压实预算只统计基线之后的新增字节，至少累计两条
新增记录后检查增长阈值；达到条件的下一次保存直接原子压实，避免先追加再重写。
内存Journal直接确认，磁盘同步及成功后发布事件的顺序保持一致。

完整检查点编码涉及序列化库与外围泛型调用方，根开发/测试profile对这组包
开启优化，保持原策略调用、检查、文件同步及确认顺序。性能诊断可通过
`MAGUMU_PERF=1` 和 DEBUG 日志分别观察编码、实际写入与Scope清理；
父子阶段耗时含嵌套工作，汇总时分别呈现。

配置工作域时，默认协调器源在固定Worker内编码快照，公开coordinator门面继续
负责替换与冻结。跨域只读请求使用有界Send-only通道，由原域受管泵转入Actor；
命令通道及知识库等线程亲和状态留在原域。Actor的内存快照复制仍在其所属域进行。
纯业务单域用法保留原协调器实现；UI工作域读取器要求应用已配置Worker。

同事实键同内容幂等，异内容 Conflict。序号校验覆盖 owner、epoch、execution 和签发范围。
内核 ExecutionId 与业务 Run 身份分开映射。瞬时 Waiting/Delta/Progress 只服务观察反馈。
工具准备期间并发转发进度与取消，完成准备后再消费实时授权。
进度转发保持单路顺序；取消可结束满诊断队列的等待，调用收尾仍等待实际排空。
旧 Usage 增量同步至请求快照，UsageDetails 以绝对值替换；重复绝对帧保持幂等。
无输出的模型失败仅记录请求错误，已有正文、Calls 与 Replay 保持原事实投影。

## 业务不变量

普通正文创建 ConversationTurn，活动 Run 中进入 FIFO 插话；显式 Task 保留人工验收层。
Run.subject 区分普通轮次、Task 与内部 Subagent。交接等待旧 Run 排空，再增加租约并转移执行权。
所有已接受调用保留配对结果，异常模型结束保留部分正文和 Calls 并停止工具准入。

模型可见工具由角色与能力选择冻结。执行在授权等待、工作区锁及 Lua 准备后复核实时角色、
父 ceiling、lease 和工具代次。动态同名注册保持新代次；新能力经可信批准后进入角色。
YOLO 只替代 Ask。公开 Client 是可信管理 API，模型通过获授工具调用业务能力。

上下文只改变投影，原始历史保持完整。工具组原子配对，来源使用稳定消息身份，
摘要发布等待原文检查点。恢复候选提交验证来源、可见性与预算，最新工具证据优先交给模型消费。
物化工具指纹只包含模型可见的名称、说明和输入Schema，并保留工具顺序。
宿主注册代次、输出Schema、默认策略和来源修订更新由实时执行准入复核；
模型可见定义相同时继续重放前缀，物化记录同步最新来源摘要。
历史接收时间和 Run 由业务接受边缘写入，JSON 历史的平铺字段和默认值保持兼容。

模型桥将 ConversationTurn/Task/Subagent 穷尽转换为 model::AuditLink。
每次首次和重试发送由显式能力执行费用准入；required 审计失败保留发送前/发送后区别及重放限制。
`model_bridge/service` 调用中立 Factory，适配请求、Observer、取消与错误。
同步计数通过 `magumu_model::calculation`；`model_bridge/token_estimate` 只适配旧 DTO，
`components/model_calibration` 只适配 Usage 与终态。算法和快照结构由 model 唯一维护。
agent.model_request/v3、api.model_client/v6及Adapter/v8保持各自合同；
agent.error/v10保留RequestInterrupted及群协作的明确领域失败。
当前工具记录为agent.tool_execution/v2；protocol/tool_presenter_v2提供
固定Error8及ToolExecution1，旧展示接口使用拥有型转换维持完整合同。
旧接口无法表达的新错误由宿主中立展示处理，业务原文保持当前错误类型。
协议使用类型化 DTO，开放 JSON 仅在明确 Data 字段传递。路径使用 compat::path::PathValue。

## LSP 共享进程与 Run 关联

`lsp/state` 在 `scope_root("lsp.owner", ...)` 中发布长期记账能力并持有会话；
工具领域的生命周期接口完成进程终止、真实 reap 和核销后，外围关闭 root Scope。
`tools/provider/capabilities::session_accounting` 经 `session_bridge` 调用同一应用的 core 接口，
应用级 owner 持续拥有进程，Run 只拥有资源观测关联。
LSP工厂客户端使用长期owner的实际调用上下文；发现Scope只取得工厂能力，
会话清理回执归长期Scope，退出时先确认进程核销再完成其退役。

`session_ledger` 以 PID 和出生身份登记进程；关联 Run 时记录累计 CPU 基线，
观测投影为关联后的 CPU 增量，RSS 只投影给活动关联。release 冻结 CPU 与完整性标记，保留审计事实。
`session_sampling` 的同一 gate 覆盖采样读取、成功提交及 associate/release 边界；
提交复核 revision 与出生身份，冲突有界重采样，耗尽返回 `InvalidOperation`，退役返回 `Closed`。
核销使用登记时捕获的出生身份；await 返回后的本地删除也复核该身份，避免旧 finish 删除复用 PID 的新登记。

## 配置与文档

app 聚合 Config，各领域 Settings/Schema 唯一声明。外围只持有所需策略设置与能力。
用户 JSONC 拒绝重复键、未知字段、非法 null、根 version 与 Provider.adapter_version；
机器 JSON 使用严格入口。Schema、Reader、Catalog 和默认值保持行为一致。
旧配置类型仅作 wire 投影，Schema 与默认值委托领域所有者。

业务深度文档继续位于 `doc/agent/`；用户入口为 `doc/app/`。
公开协议命名空间沿用现有身份，源码与测试包使用 `magumu_orchestration`。
诊断使用 tracing，携带明确阶段与身份，正文、凭据、工具参数和原始错误留在业务数据边界。

## 验证入口

`components/journal.rs` 仅在 `cfg(test)` 下装配 `task_fault_tests/`。
其 Journal 屏障替换既有策略插槽，核对 sync 前与确认前切点、真实文件副作用、
暂停与拆分排空以及 reviewer 版本身份；恢复过程保持零模型请求。
测试使用临时 Journal 和本地模型，屏障及故障实现留在测试模块。

```sh
cargo test -p magumu_orchestration --test task_publication
cargo test -p magumu_orchestration --test task_execution
cargo test -p magumu_orchestration --test task_management --test task_management_review
cargo test -p magumu_orchestration --test task_model_management --test task_split_drain
cargo test -p magumu_orchestration --lib components::journal::task_fault_tests
cargo test -p magumu_orchestration --test typed_protocol --test page_wire
cargo test -p magumu_orchestration --lib model_bridge
cargo test -p magumu_orchestration --lib components::model::calibration
cargo test -p magumu_orchestration --lib resources::session
cargo test -p magumu_orchestration --lib tools::provider::capabilities
```

模型桥测试入口包含 DTO 投影与 AfterSend 组合；session 测试入口包含 CPU 基线、release 冻结、
采样 gate、冲突重试、退役及出生身份；capabilities 测试核验核销期间 PID 重登记的身份保护。
Linux 专属进程测试须在 Linux 执行。再按改动选择权限、预算、历史、上下文及真实 LSP 跨 Run 回归，
使用本地回环服务、临时凭据及隔离 Journal。命令是验证入口，结果以实际执行为准；构建由主线程按统一锁协调。
