# 会话与显式任务（2026）

普通用户正文通过 `SendMessage` 进入当前 Agent 的 Session。
每次提交创建独立 `ConversationTurn`，沿唯一 Actor、Scheduler 和 Worker
产生真实 Run、原始消息、工具记录与 Journal，业务任务目录的数量保持原值。
图片和工具结果继续使用类型化内容及原有完整配对规则。

显式业务任务由 `StartTask` 创建并分配给指定 Agent。
全局管理者仍可使用 `CreateTask`、`Assign`、依赖、交接与人工验收 API。
`Run.subject` 精确标明 ConversationTurn、Task 或内部 Subagent；
Run 的数字调度索引 `task` 仅用于解析所属执行记录，消费者应先检查 subject。

## 持久预算

任务的 `budget` 在接受创建时冻结，包含四项可选正整数：

存档中的`budget`可以省略，缺失时各预算维度均无上限；
已有字段按原值恢复，新任务继续执行创建时的预算冻结规则。

- `max_model_requests`：默认采用当前 `max_steps`，内置默认值 32；
  `max_steps: null`使新任务的默认请求次数无限，显式正整数预算优先
- `max_input_tokens`：累计输入 token 准入上限
- `max_output_tokens`：累计输出 token 预留上限
- `max_tool_calls`：模型提交的工具调用上限，包含完成及失败调用

每次真实模型生成、Provider 重试、模型故障转移与 Run 内自动摘要都经过
同一持久费用准入。内部 subagent 的模型与工具消耗计入显式根任务。
输入沿受管客户端的 UTF-8 与图片瓦片保守计数，输出沿本次最大输出预留；
未知用量、失败及取消保留已接受预留。请求带输出 token 预算时，首次生成
将发送上限收紧到剩余额度，重试须完整容纳原请求的输出上限。
`Task.usage` 表示这些保守预留，供应商实际用量独立留在 Run 请求记录。

预算拒绝发生在生成调用之前。耗尽后任务进入 Failed，错误为
`TaskBudgetExceeded`，维度明确区分 ModelRequests、InputTokens、OutputTokens、
ToolCalls。交接、暂停、返工及进程恢复沿用累计预算。

## 完成与验收

只有当前显式 Task 获得 `task_complete`。
参数只有结果 `summary`，任务、Agent、Run 和 lease 从 Actor 的真实执行记录
绑定。普通会话、内部子域、旧租约、取消和重复完成有明确拒绝原因。

完成调用须独占一个模型工具批次；混合批次中的完成调用返回 MixedBatch，
其余调用沿原顺序执行并逐一保存配对结果。成功回执等待 Journal 检查点，
随后 Worker 保存工具结果并结束本次模型循环。

Task 的执行完成状态为 AwaitingReview。可信用户的 `Accept` 才将其变为
Completed，`Rework` 则在新租约下重新执行。自然语言宣布完成只保存为正文；
缺少完成协议时追加当前任务提醒，再次生成继续经过有限预算准入。
错误与用户取消直接结束当前执行。

配置模型 `tools=false` 的显式任务在生成前拒绝，返回
`TaskCompletionUnavailable`。完整外部 Agent 后端目前拥有普通会话与取消链，
其显式任务入口同样拒绝，直到后端提供可绑定宿主完成协议的真实能力。

## 恢复

Journal 恢复原文、轮次、Task、预算和完成事实，同时暂停待运行记录及标记
中断 Run。恢复本身产生零模型请求，已接受的工具副作用沿原记录保存。
显式 Task 由可信用户选择恢复或返工；普通会话由新的用户提交继续。
