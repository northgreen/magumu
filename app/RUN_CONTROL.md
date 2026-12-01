# 模型与运行控制（2026）

## 超时故障转移与推理

Provider 的 `retry.failover` 是按顺序尝试的模型或 Provider 名称列表。
完整模型名为 `provider/model`；Provider 名称展开为其模型声明顺序。
配置拒绝空目标、重复目标、未知目标、循环及超过八次的转移链。
原 Provider 的全部实际 attempt 都以阶段超时失败且尚未发布任何事件时，
Worker 才进入下一目标。混合 HTTP/传输错误、401/403、权限或费用拒绝、
取消均保留原错误；文本、工具、usage、replay 和结束事件都会关闭重放窗口。

每个目标重新检查实际输入预算、模型和 Adapter 能力、thinking 与费用。
请求记录保存实际模型、冻结推理等级、父请求索引和完整 attempt 失败链。
故障转移只作用于当前逻辑请求；工具执行后下一轮仍从 agent 的所选模型开始。
历史工具副作用只执行一次，各次调用与结果保持完整配对。

模型 `thinking_levels` 声明支持的等级；配置根 `thinking` 是普通 agent 默认值。
支持 `off`、`minimal`、`low`、`medium`、`high`，未知值严格拒绝。

```text
/thinking                    查看当前 agent 生效等级
/thinking high               设置当前 agent
/thinking inherit            继承普通默认值
/thinking default low        设置普通默认值
/thinking default inherit    恢复模型参数默认值
```

等级在逻辑请求开始时冻结，同一故障转移链保持相同值。
目标未声明支持时返回 `ThinkingUnsupported`，请求发送前即停止。
summary、historian 与知识维护继续使用各自独立的 TaskModel 推理策略。

Responses 的 opaque 状态绑定 Adapter、Provider、endpoint 和远端模型。
切模型和故障转移只过滤请求副本中的异域状态；同域信封保留，异域消息仍保留
可移植正文、工具调用及结果。返回原模型时可继续使用其同域历史。
Journal 原文与原信封始终完整保存。

## 会话轮次、显式任务与完成

普通正文在空闲时由`SendMessage`创建`ConversationTurn`，活动Run期间接受为
FIFO插话。主Run结束时，剩余待发项按接受顺序转为普通轮次，保留稳定ID并核销
原记录。轮次自然结束为`Completed`，保存在`Snapshot.turns`。
`Snapshot.tasks` 仅保存显式 Task；内部子域使用 `internal_executions`。

`/task [预算选项] 目标|验收标准`创建显式Task，兼容显式`--`分隔正文。
空正文或空验收标准拒绝；省略验收标准采用“由可信用户验收执行结果”。
预算选项置于正文前，正文开始后按原样保留后续选项字样。选项与字段分别为：

| 选项 | TaskBudget 字段 |
|---|---|
| `--max-model-requests` | `max_model_requests` |
| `--max-input-tokens` | `max_input_tokens` |
| `--max-output-tokens` | `max_output_tokens` |
| `--max-tool-calls` | `max_tool_calls` |

值须为正整数。请求次数省略时，仅在 `max_steps` 为 `Some` 时补入默认值；
`max_steps=null` 表示持续执行，请求次数保持无限额。显式任务预算仍逐项生效，
其余维度省略时保持无限额。
实际请求次数包含重试、故障转移、上下文生成与内部子域生成；输入与输出按
持久预留准入，失败和取消保留预留。工具计数包含完成调用与失败调用。
超限返回 `TaskBudgetExceeded` 及具体维度。当前尚未提供活动时长预算。

显式 Task 须通过单独的 `task_complete` 调用提交完成，参数仅含非空 `summary`
（最多 8192 字符）。宿主按真实 Run、执行者和 lease 绑定完成事实，
检查点确认后返回回执；真实回执交付且工具、Scope、子域排空后才进入
`AwaitingReview`。可信用户另行 `Accept` 才进入 `Completed`。
自然语言完成声明保留为正文；当前完成参数仅支持摘要，尚无 `status=failed`。

模型声明 `tools=false` 或 agent 使用外部 backend 时，显式 Task 在付费生成前
返回 `TaskCompletionUnavailable`。外部 backend 完成通道尚未实现；
普通会话仍可使用外部执行后端。预算与完成入口示例见[工作流](WORKFLOW.md)。

## 插话与停止

普通发送在忙时与`/interject 正文`共用FIFO插话队列；当前工具组结果闭合后，
下一次准备上下文时依序交付一次。停止优先，Run结束后剩余项转普通轮次。

```text
/inputs                 查看当前待发输入
/inputs 123             查看指定输入
/withdraw               撤回最新待发项（LIFO）
/withdraw 123           按稳定ID撤回
/input-edit 123 新正文  修改指定待发项
```

Actor裁决交付、修改及撤回，已交付或已撤回项返回`InvalidTransition`。
撤回确认后，TUI将正文和附件恢复到原agent的编辑Buffer；已有新草稿时合并保留。

运行级首次 Esc 温和停止：活动工具组先收尾，随后停止；仅模型生成时取消模型。
连续 Esc 升级为工具取消；同步 C 等无法强制抢占的调用继续受管排空，
代码租约保留至真实调用返回。模态、补全、Visual 和快捷键前缀优先消费 Esc。

## 内部 subagent

`subagent` 工具显式选择 `role`、`model`、`tools`、`prompt`，可指定收紧的
`max_steps`。省略或 `null` 继承父上限，父级无限时可指定有限正整数。
子域拥有独立主体、Session、Execution、Run、上下文和资源作用域，
执行保存在 `Snapshot.internal_executions`，全局 agent 目录保持原样。

工具能力取父冻结工具与所选角色的交集，并受父字段权限和实时授权约束。
可信主管身份无法获得该工具。并发、费用、嵌套、工作区写锁均复用宿主约束；
父结束或取消须等待子调用真实排空。Journal 恢复只恢复事实，不重放任务。
配置 `subagents` 限制累计任务数、并发和深度。

## btw只读支线

活动主Run期间使用`/btw 问题`显式创建只读支线；缺少活动主Run时拒绝。
创建时冻结父上下文快照，支线使用独立Session、Execution、Run与资源作用域，
复用父模型，主上下文继续独立运行。`btw.parent`可显式读取绑定主线状态、
后续信息并反馈；它只针对创建时绑定的父会话。
支线可见工具限定为经宿主核验的内置读取能力及绑定父会话反馈入口，
shell、管理、知识写入和嵌套子域均被执行层拒绝。
父来源墓碑、实时权限与取消约束持续生效；父Run结束、取消或权限修订时
回收支线，等待真实调用排空。根`btw.enabled`默认true，false时返回
`ToolUnavailable`并保持零支线请求，修改配置后重启生效。

## 退出

`/quit`通过共享命令目录派发`ui.quit`，与退出快捷键沿同一受管关闭链排空。
命令词补全只填入正文，Enter提交才执行退出；参数须符合空参数语法。

## 新会话清理

空闲时 `/clear` 切换到新 Session；活动执行或排队轮次、任务会明确拒绝。
角色、模型、thinking、权限与长期知识保留，草稿及草稿附件保留。
旧 Session 原文和工具结果归档可授权查询，运行与会话绑定继续保存。
新会话重建物化状态并更换缓存身份；待发旧插话清除，旧 Run 事件按代次隔离。
历史及附件原件继续留存，命令不执行物理删除。
