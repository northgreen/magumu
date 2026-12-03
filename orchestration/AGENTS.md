# 外围执行与编排

包名 `magumu_orchestration`，Rust 2024。模型、工具与回调在同一
Tokio `LocalSet` 和 `composition_host::Application` 中受管执行。
职责基准：2026-12-03。最小执行内核见 `../agent/AGENTS.md`。

## 所有权

- `types`、`coordinator`、`dispatch`、`scheduler`：Agent/Session/Task/Run、命令、队列、依赖、修订与执行租约。
- `runner/`：应用 Worker、内核服务适配、事实接收与业务终态提交。
- `permission/`、`approval`、`capability/`：实时策略、审批、父 ceiling、工具选择与可信候选发布。
- `context/`、`instructions`、`runtime_prompt`、`prompts/`：投影、物化、压缩、恢复与提示词资源。
- `journal`、`checkpoint/`：原始业务历史、检查点确认和单写者持久化。
- `model_bridge/`、`components/`、`protocol/`：旧应用接口与中立模型/工具服务的受管桥及 wire 投影。
- `config/`：角色、调度与上下文策略等外围字段；完整应用 Config 由 app 聚合。

依赖方向为 agent/model/tools-provider/knowledge/host/config。
禁止引入 MCP/ACP 协议实现或 reqwest/image/base64/httpdate 生产依赖。
模型 HTTP、凭据和 Provider/Model 设置唯一声明归 model；工具默认规则及运行实现归 tools-provider。
主题与平台剪贴板归 TUI。

## Actor 与执行屏障

Actor 独占 Snapshot、审批、lease/revision、预算和候选提交。
上下文构建、摘要、知识检索、Lua 准备及模型等待在 Actor 外执行。
候选提交重新验证来源、修订、租约与取消状态。

内核 Loop 通过外围实现的 TurnSource/Facts/Events 接入业务。
请求事实持久确认后准入模型，助手事实确认后准入工具，工具批次全部排空、原序配对并确认后才准备下一轮。
Scope 排空后接收 Drained，业务终态检查点确认后对外完成。子回答等待终态 Receipt，完成链避免自等待。
存储失败停止后续准入，已开始写入由 owner 排空；恢复时保留原始事实并禁止自动重放工具。

同事实键同内容幂等，异内容 Conflict。序号校验覆盖 owner、epoch、execution 和签发范围。
内核 ExecutionId 与业务 Run 身份分开映射。瞬时 Waiting/Delta/Progress 只服务观察反馈。

## 业务不变量

普通正文创建 ConversationTurn，活动 Run 中进入 FIFO 插话；显式 Task 保留人工验收层。
Run.subject 区分普通轮次、Task 与内部 Subagent。交接等待旧 Run 排空，再增加租约并转移执行权。
所有已接受调用保留配对结果，异常模型结束保留部分正文和 Calls 并停止工具准入。

模型可见工具由角色与能力选择冻结。执行在授权等待、工作区锁及 Lua 准备后复核实时角色、
父 ceiling、lease 和工具代次。动态同名注册保持新代次；新能力经可信批准后进入角色。
YOLO 只替代 Ask。公开 Client 是可信管理 API，模型通过获授工具调用业务能力。

上下文只改变投影，原始历史保持完整。工具组原子配对，来源使用稳定消息身份，
摘要发布等待原文检查点。恢复候选提交验证来源、可见性与预算，最新工具证据优先交给模型消费。
历史接收时间和 Run 由业务接受边缘写入，JSON 历史的平铺字段和默认值保持兼容。

模型桥将 ConversationTurn/Task/Subagent 穷尽转换为 model::AuditLink。
每次首次和重试发送由显式能力执行费用准入；required 审计失败保留发送前/发送后区别及重放限制。
既有 agent.model_request/v3、api.model_client/v6、Adapter/v8、agent.error/v8 等协议身份和指纹保持原合同。
协议使用类型化 DTO，开放 JSON 仅在明确 Data 字段传递。路径使用 compat::path::PathValue。

## 配置与文档

app 聚合 Config，各领域 Settings/Schema 唯一声明。外围只持有所需策略设置与能力。
用户 JSONC 拒绝重复键、未知字段、非法 null、根 version 与 Provider.adapter_version；
机器 JSON 使用严格入口。Schema、Reader、Catalog 和默认值保持行为一致。

业务深度文档继续位于 `doc/agent/`；用户入口为 `doc/app/`。
公开协议命名空间沿用现有身份，源码与测试包使用 `magumu_orchestration`。
诊断使用 tracing，携带明确阶段与身份，正文、凭据、工具参数和原始错误留在业务数据边界。

## 验证入口

```sh
cargo test -p magumu_orchestration --test task_publication
cargo test -p magumu_orchestration --test task_execution
cargo test -p magumu_orchestration --test typed_protocol --test page_wire
```

按改动选择权限、预算、历史、上下文、模型桥与工具桥回归；
使用本地回环服务、临时凭据及隔离 Journal。构建由主线程按统一锁协调。

TODO：源码冻结后逐项复核模型/工具桥消费链、旧实现清理、终态 Receipt 屏障、
Config 字段归属及完整 wire 冻结对照。目录中的临时重导出以领域所有者为最终归属。
