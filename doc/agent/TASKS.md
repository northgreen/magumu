# 会话、任务图与审查（2026）

普通用户消息创建 `ConversationTurn`，显式目标创建 `Task`。两者沿同一个
Actor、Scheduler、Worker 和 Journal 产生真实 Run，`Run.subject` 区分其身份。
这些业务职责由 `orchestration/src/` 持有，包名 `magumu_orchestration`。
`task_management.rs`、`task_commands.rs`、`task_review.rs` 和 `task_tools.rs`
分别保存任务扩展、管理命令、独立审查与模型工具边缘。
`runner/kernel_adapter/{turns,tools}.rs` 将续写和退出准入接入
`magumu_agent` 最小内核，由内核管理工具批次、事实屏障和执行排空。
任务图可以包含多个入口、多个终点与独立目标；任务操作见
[任务图与审查](../tui/TASKS.md)。

## 创建、分配与开始

`CreateTask` 创建未分配任务，`AssignTask` 指定执行者，`StartAssignedTask`
打开开始门控。`StartTask` 是创建、分配并开始的原子组合入口；原有 `Assign`
保留直接分配并调度的组合语义。

调度器检查任务的开始门控、真实归属、前置任务审查结果、祖先门控、预算及资源。
前置任务只有进入 `Completed` 才释放后继；分叉可以并行推进，汇合等待全部前置。
运行中的改派沿旧 Run 的取消和排空链回收后交接执行租约。

模型通过受限 `task.manage` 管理任务，操作仍核验真实调用者、角色、权限上限及
任务修订。可信用户 `Client::command` 保留独立管理入口。

## 持续执行与明确停止

当前显式 Task 通过 `task_complete` 提交成果摘要。宿主绑定实际 Task、Agent、
Run 与 lease，拒绝旧租约、重复完成、取消及主体失配。普通自然语言收尾会追加
继续工作提示。

`task_stop` 提交 `blocked`、`reason` 和 `evidence`，表达有理由的阻塞或失败。
工具事实持久确认后，本次执行沿真实资源链收尾；用户也可使用 `StopTask`。
模型故障、预算超限、权限拒绝及用户取消保留明确的错误分类。

完成或停止调用须独占模型工具批次。成功回执等待 Journal 检查点，Worker 保存
真实工具回执，并等待已接受工具、作用域和内部执行排空。

## 人工与无人值守审查

执行完成后为 `AwaitingReview`。可信用户 `Accept` 记录人工审查通过并置为
`Completed`，`Rework` 记录返工要求并重新执行。审查绑定具体成果租约；旧成果
审查结果保留为历史证据。

YOLO 模式为任务启动独立 reviewer agent。默认使用 `reviewer` 角色、原任务的
模型和工作区。审查主体具有独立 Agent、Task、Session 和 Run，保存 `review_of`
绑定，禁止自审及审查递归。

reviewer 通过独占批次的 `task_review` 提交 `accepted` 和 `reason`。宿主核验
reviewer 身份、被审任务、成果版本及当前审查绑定，持久确认后等待 reviewer Run
排空，再应用结论。记录包含自动审查标记、reviewer、Run、成果版本和依据。

自动审查通过后释放后继，驳回后同一任务换新租约返工。缺 reviewer 角色、能力、
预算或有效结论时展示审查受阻；用户仍可进行人工验收或返工。

## 暂停与干预

父任务暂停控制当前推进位置，子任务保留自己的状态。准入检查逐祖先读取门控；
暂停屏障阻断新执行，活动 Run 仍需真实排空。恢复时重新检查依赖和执行条件。
其他任务的状态保持原样。

完成事实与暂停按 Actor 接受顺序裁决：已接受完成后拒绝新暂停；已接受暂停后
拒绝迟到的完成提交。等待排空的界面显示 `Pausing`，资源回收后显示 `Paused`。

## 等价拆分与影子参考

`SplitTask` 接受 `TaskSplitNode` 数组，包含目标、验收、覆盖说明、可选执行者及
子图内零起点依赖索引。整个图校验成功后一次发布；空图、自依赖、重复或缺失
前置及循环返回明确错误。

原任务身份与外部依赖保持稳定。`TaskShadow` 保存拆分前目标、验收、预算、已用量
和前置依赖。子任务继承祖先前置门控；旧父 Run 排空之前，子图保持等待。

原任务等待子图时释放执行槽，全部子任务审查通过后由原执行者进行整合，再对照
影子参考提交整体验收。任务图展示子节点汇合到原任务的实际关系。

## 预算守恒

`TaskBudget` 包含四项可选正整数：

- `max_model_requests`：真实模型请求次数；创建时缺省采用 `max_steps`
- `max_input_tokens`：累计输入 token 准入上限
- `max_output_tokens`：累计输出 token 预留上限
- `max_tool_calls`：模型工具调用次数，包含完成、审查与失败调用

`max_steps: null` 使默认请求次数无限，显式正整数任务预算优先。所有模型尝试、
重试、故障转移、上下文生成和内部执行均沿受管准入记账。

拆分保持原预算上限和累计消耗。子图、嵌套拆分、整合、审查与返工沿同一预算
祖先链原子预留；并发准入先检查全部相关额度，再提交整批用量。多个独立目标
分别拥有预算域。

输入按实际请求保守计数，输出按本次上限预留；失败、取消和未知用量保留已接受
预留。首次生成可收紧输出上限，重试必须容纳原请求输出上限。
`TaskBudgetExceeded` 明确携带 ModelRequests、InputTokens、OutputTokens 或
ToolCalls 维度，拒绝发生在新请求或工具执行之前。

## 持久化与恢复

`Snapshot.task_metadata` 保存开始门控、暂停、拆分关系、影子参考、审查和停止
事实，Task 的既有执行事实仍归 `Execution`。结构化 DTO 与命令同步版本。

Journal 检查点确认后发布成功回执。恢复保留已提交事实、审查记录和预算，活动
执行标记中断，待执行记录等待显式恢复。恢复本身产生零模型请求，原始工具结果
及已发生副作用证据保留。

模型声明 `tools=false` 或外部 backend 尚缺受管完成通道时，显式任务返回
`TaskCompletionUnavailable`，普通会话沿其既有后端执行。
