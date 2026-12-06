# 交互工作流（2026）

本指南说明当前 TUI 已接通的操作、配置入口与执行边界。
先用一个小型只读任务确认模型、角色和工作区，再开启写入或并行任务。
安装与 `make install` 入口见[项目说明](../../README.org)；
可选模块的构建与安装以各模块指南为准。

## 角色、模型与思考等级

角色决定职责、提示词、工具选择和权限；模型决定请求目标及预算。
配置 `default_role` 引用已声明角色，省略或设为 `null` 时选角色首项。
`default_model` 独立控制缺省模型选择。恢复的 agent 保持已有选择。

```text
/agent 助手
/agent 审查员 reviewer
/agent 实现员 implementer provider/main /绝对路径/工作区
/model provider/main
/model default
/model default provider/main
```

名称、角色和模型可通过命令候选核对；示例中的 `provider/main`
须换成实际目录中的模型名。`/agent 名称` 使用启动配置的默认角色；
完整位置参数语法为 `/agent 名称 [角色] [模型] [工作区]`。
省略工作区沿用当前 agent 的工作区，尚无 agent 时采用进程工作目录。
`/model` 切换当前 agent 的模型；`/model default` 查询或设置后续选择的默认值，
已有 agent 的模型保持原选择。缺省选择依次使用显式请求、当前默认、
已发布目录首项；没有可用模型时返回 `NoAvailableModel`。

```text
/thinking
/thinking high
/thinking inherit
/thinking default low
/thinking default inherit
```

`/thinking` 查询当前 agent 的有效等级；单独设置等级覆盖该 agent，
`inherit` 清除此覆盖。`default` 查询或设置普通 agent 的默认等级，
`default inherit` 清除默认覆盖，交由模型参数默认行为处理。
等级只接受 `off`、`minimal`、`low`、`medium`、`high`。
模型须在 `thinking_levels` 中明确声明所选等级，否则返回
`ThinkingUnsupported`。等级在逻辑请求开始时冻结；后台摘要、historian
和知识维护使用各自的 TaskModel 策略。
思考等级控制请求策略，私有推理内容的公开展示没有保证。

### 超时故障转移

Provider 的 `retry.failover` 按配置顺序列出完整模型名或 Provider 名称。
Provider 目标按其模型声明顺序展开。启动校验拒绝未知或重复目标、
空模型 Provider、循环及超过八次的转移链。

仅在原 Provider 的全部实际 attempt 都以 `ModelTimeout` 阶段超时失败、
且尚未发布任何消费者事件时进入转移。文本、工具、usage、replay 和结束事件
都会关闭该窗口；HTTP 错误、普通传输错误、权限或费用拒绝及取消保留原语义。

每个目标重新检查模型能力、thinking、输入预算与费用。
转移只影响当前逻辑请求；工具执行后的下一轮仍从 agent 所选模型开始。
历史工具调用与结果保持配对，原有副作用保留。异域 opaque 状态从请求副本中过滤，
原始 Journal 保留。配置与失败链详见[运行控制](RUN_CONTROL.md)和
[Provider 重试](PROVIDER_RETRY.md)。

## 发送、插话与两级 Esc

输入框上方以紧凑六点盲文动画指示模型生成和工具执行，等待输入、授权、资源和
暂停时显示静态状态。长工具按秒更新耗时，短于一秒时显示毫秒；完成后保留最终耗时。
动画只更新展示反馈，业务执行和原始工具结果沿原流程提交。

在输入框按 Enter 发送，Alt+Enter 换行。普通正文通过 `SendMessage`
在空闲时创建独立`ConversationTurn`，忙时进入当前Run的FIFO插话队列。
也可显式使用`/interject`：

```text
/interject 请先核对现有测试，再继续修改
```

模型生成期间，插话中断当前请求，保留已接收的正文、完整调用、Replay和用量。
尚未执行的调用补齐中断回执；请求清理及事实确认后沿同一Run继续准备上下文，
按FIFO交付插话，每条交付一次。工具组执行期间，先等待整组结果配对和确认。
当前轮次已经进入收尾时，新输入排队为新的会话轮次，等待前轮排空后处理。
每个 agent 最多保留 128 条待发插话，每条为非空文字且至多 2 MiB。
普通发送保留正文及附件；`/interject`的命令正文为文字。
停止优先；主Run结束后剩余项按接受顺序转普通消息，稳定ID沿用且只转移一次。
用`/inputs [ID]`查看，`/withdraw [ID]`撤回（省略ID取最新待发项），
`/input-edit ID 正文`修改指定项。已交付项拒绝修改；撤回确认后恢复原编辑Buffer，
已有新草稿和附件继续保留。

运行级 Esc 使用两级停止：

1. 首次温和停止：有活动工具组时先收尾，再停止；仅生成模型回复时取消生成。
2. 同一 Run 在升级窗口内连续再按 Esc，升级为工具取消。

默认升级窗口为 800 ms；其他动作或 Run 更换会打断连续升级。
模态窗口、补全、Visual、Hydra 和快捷键前缀先处理自身的 Esc。
先确认这些局部状态已退出，再观察 Run 停止通知。
第二级仍等待真实调用排空；同步 C 等无法抢占的调用持有代码租约直到返回。
取消会保留已有部分回复和工具结果，已发生的外部副作用须另行检查。

## 显式任务、预算与验收

需要目标、验收标准与预算时，使用 `/task`：

```text
/task --max-model-requests 8 --max-tool-calls 20 核对权限流程|给出验证结果
```

预算选项位于正文前，值为正整数；正文也可用显式`--`分隔。
首个`|`分隔目标与验收标准，正文开始后保留原样；空正文或空验收标准拒绝。
省略验收标准时采用“由可信用户验收执行结果”。

| 命令选项 | TaskBudget 字段 | 含义 |
|---|---|---|
| `--max-model-requests` | `max_model_requests` | 实际模型请求次数 |
| `--max-input-tokens` | `max_input_tokens` | 累计输入准入上限 |
| `--max-output-tokens` | `max_output_tokens` | 累计输出预留上限 |
| `--max-tool-calls` | `max_tool_calls` | 工具调用次数 |

请求次数省略时，仅在 `max_steps` 为 `Some` 时补入该默认值；
`max_steps=null` 表示持续执行，请求次数保持无限额。显式任务预算仍逐项生效，
其余维度省略时保持无限额。
模型请求、重试、故障转移、上下文生成及内部子域生成均计入显式父任务预算。
输入和输出按持久预留准入，失败或取消仍保留预留；工具计数包含失败调用
与 `task_complete`。超限返回带具体维度的 `TaskBudgetExceeded`。
当前预算覆盖上述四个维度，活动时长预算尚未提供。

显式 Task 的模型须单独调用 `task_complete`，参数仅含非空 `summary`
（最多 8192 字符）。宿主从真实 Run 和 lease 确定任务，检查点确认完成事实；
Worker 收到真实回执并排空工具、Scope 和子域后，任务进入 `AwaitingReview`。
可信用户另行执行 `Accept` 后才进入 `Completed`；自然语言完成声明仅作为正文。
YOLO 模式由独立 reviewer agent 调用 `task_review` 提交自动审查结论；
通过后释放后继，驳回后在原预算内返工。创建、独立分配／开始、依赖编辑和
保留影子参考的拆分操作见[任务图与审查](../tui/TASKS.md)。
完成工具只提供摘要提交，当前协议未提供 `status=failed` 参数。

模型声明 `tools=false` 或 agent 使用外部 backend 时，显式 Task 在付费生成前
返回 `TaskCompletionUnavailable`。外部 backend 的显式任务完成通道尚未接通；
普通对话继续按各自执行后端运行。

## 内部子任务与全局 agents

`/agent` 创建可单独选择、分配任务和长期保留的全局 agent。
模型工具 `subagent` 创建当前父 Run 拥有的临时执行域：
独立主体、Session、Execution、Run 和上下文，结果返回父调用。
内部执行保存在 `Snapshot.internal_executions`，全局 agents 目录保持原样；
`Snapshot.tasks` 仅保存显式 Task，普通轮次保存在 `Snapshot.turns`。
通过以下命令查看内部域与排空状态：

```text
/subagents
```

工具参数要求显式给出 `role`、`model`、`tools`、`prompt`，
可选 `max_steps` 只能沿父级收紧。角色须允许 `subagent`，调用仍经过管理权限。
子工具须同时属于父 Run 冻结工具集及所选角色，
并继续受父字段权限、实时授权、模型费用和工作区写锁约束。
`agent.create`、`agent.delegate`、`agent.handoff` 禁止作为子工具传入；
可信主管身份也禁止内部 `subagent`。

配置 `subagents` 默认累计任务数 32、并发数 4、深度 4；
字段分别是 `max_tasks`、`max_concurrent`、`max_depth`。
它们还受宿主全局和单模型执行限额约束。
父 Run 结束或取消须等子调用真实排空；恢复只保留历史事实，任务执行由显式操作启动。
权限与能力选择详见[能力组](../agent/CAPABILITIES.md)及
[工具权限](../agent/PERMISSIONS.md)。

## 清理当前会话

### 主线运行中的只读提问

`/btw 问题`为当前活动主Run创建快照隔离的只读支线，主线继续运行。
支线可通过`btw.parent`读取绑定主线状态、后续信息并反馈；主上下文保持独立。
父Run结束、取消或权限修订会回收支线，工具范围受只读ceiling约束。
`btw.enabled`默认true，关闭后显式创建返回`ToolUnavailable`；配置修改需重启。
详细边界见[运行控制](RUN_CONTROL.md#btw只读支线)。

### 切换会话

```text
/clear
```

仅在当前 agent 的活动执行及轮次、任务队列清空，且真实 Run 已排空时执行；
条件未满足返回 `InvalidTransition`。它切换到新的 Session，
重建会话物化状态与缓存身份，清理旧插话并取消旧会话的 historian 工作。

保留项目包括：

- agent 身份、角色、模型、thinking 和权限；
- 长期项目知识；
- 当前草稿与草稿附件；
- 旧 Session 原文、工具结果及 Run 与会话的绑定，供授权查询。

`/clear` 只切换会话，历史与附件原件继续留存。
要重建当前会话投影，可查看[上下文指南](../agent/CONTEXT.md)中的
`/ctx-flush` 与 `/rebuild`。

## 富文本 Keymap 与 which-key

```text
/keymap
/keymap export
/describe-key Ctrl+w v
/which-key off
/which-key on
```

`/keymap` 打开可搜索的富文本目录。直接输入筛选，↑↓选择，Enter 切换详情，
Backspace 删除搜索字，Esc 从详情返回列表或关闭目录。
目录显示来源、作用域及有效、遮蔽、未激活、已解绑、不可用状态；
`/keymap export` 查看合并定义，`/describe-key` 解释序列且保持动作未执行。

which-key 在合法前缀或 Hydra 出现后延迟显示下一键，默认开启、等待 400 ms，
最大 48 列、12 行。右下角浮层保持输入焦点；关闭提示仍保留原按键匹配行为。
`/which-key` 无参数或使用 `toggle` 切换当前进程的提示开关。

独立 Keymap 使用无版本 JSONC，支持行块注释和尾随逗号。
平台配置目录自动选择唯一的 `keys.jsonc` 或 `keys.json`，双文件报歧义；
缺失采用内置默认值。`--keys PATH` 优先，显式文件缺失时报错。
以下为完整的偏好覆盖示例：

```json
{
  "stop_escalation_ms": 800,
  "which_key": {
    "enabled": true,
    "delay_ms": 400,
    "width": 48,
    "height": 12
  }
}
```

`stop_escalation_ms` 接受 1..10000；`delay_ms` 接受 0..60000，
0 表示立即显示；`width` 接受 16..240，`height` 接受 5..80。
动作可按全局、模式、Buffer 局部绑定及 Hydra 配置。
默认 Ctrl+W 前缀用于窗口操作，Ctrl+W Space 进入持续窗口 Hydra；
退出、取消入口须保留。完整字段、匹配优先级、Vim 编辑与窗口操作见
[Keymap 指南](../tui/KEYMAP.md)。

## 外部编辑器与预设

```text
/editor
/editor draft
/editor role reviewer
```

前两个命令编辑当前可编辑草稿；角色入口编辑指定角色的提示词正文。
保存草稿后回到输入框，确认内容再发送。角色保存通过实时比较提交，
只更新运行时角色正文，角色文件仍由用户维护；共享该角色的后续请求使用新正文。

应用根配置可指定编辑器：

```json
{
  "external_editor": {
    "argv": ["nvim"]
  }
}
```

这是配置片段，合入现有应用配置使用。选择优先级为：

1. 非空 `external_editor.argv`；
2. 非空 `VISUAL`；
3. 非空 `EDITOR`；
4. PATH 发现：Unix 依次查找 nvim、vim、vi、nano，Windows 查找 notepad.exe。

程序与参数直接执行，临时正文路径作为最后一个参数；shell 表达式保留字面值。
需要等待 GUI 编辑器退出时，请在 `argv` 中配置其等待参数。
启动前退出 raw mode、备用屏幕、鼠标及括号粘贴捕获，编辑结束恢复终端。
这段时间终端交给编辑器，后台任务仍可能推进业务状态。

提交前核对原 Window、Buffer、revision 和原始草稿；角色额外比较完整原角色。
并发改动或原窗口绑定变化返回 `InvalidTransition` 并保留当前值。
编辑结果只接受至多 2 MiB 的常规 UTF-8 文件。
进程或结果失败区分 `Io`、`Exit`、`Cancelled`、`InvalidFile`、`TooLarge`、
`InvalidUtf8`、`Restore`；发生失败后先检查提示与草稿再重试。

预设是可复用的用户消息模板，存放于全局 `presets/` 或可信项目
`.magumu/presets/`；角色提示词文件独立管理。

```text
/prompt list
/prompt show review
/prompt reload
/prompt use review -- "agent/src" "权限与清理"
/prompt:review "agent/src" "权限与清理"
```

`/prompt use` 和别名展开后走普通用户消息入口，创建独立会话轮次。
需要先审阅、修改再发送时，将准备好的正文放入草稿，再使用 `/editor draft`。
修改磁盘预设模板后用 `/prompt reload` 刷新目录；`/editor role` 只修改角色层。
参数、文件格式、冲突与代次规则统一见[提示词预设](PROMPT_PRESETS.md)。

## 工作区、VCS 状态与语言

右下高亮状态段显示当前 agent 工作区的 Git/JJ 状态：
短提交 ID、可用的 JJ change ID，以及表示有修改的 `*`。
查询中、查询失败、无仓库和未提交各有独立提示。
后台约每秒采样，切换 agent 后按对应路径读取状态；绘制只消费缓存快照。

```text
/worktree /绝对路径/新工作区
```

目标须由实际 VCS 服务创建，再在 `/agent` 中选择该路径。
已有文件保持原样；任务完成后的审查、提交与合并由用户显式执行。
提供者、授权与回收边界见[VCS 指南](../agent/VCS.md)。

```text
/language
/language en-US
/language zh-CN
```

语言切换更新界面及后续请求尾部 runtime 数据中的有效语言；稳定 system、
工具正文、历史、角色提示词、预设模板和原始诊断保持原文，
按键匹配及命令语法保持原样。
启动语言由 `localization.language` 配置，资源覆盖与回退见
[界面语言](LOCALIZATION.md)。

## 配置校验与可选能力

应用与独立 Keymap 使用无版本 JSONC，支持行块注释和尾随逗号；
每层嵌套对象先严格拒绝重复键，再校验未知字段、错误类型、非法 null 与范围。
根 `version` 和 `Provider.adapter_version` 也会被拒绝。
标准配置采用同目录 `config.jsonc` 或 `config.json` 唯一候选，双文件报歧义。
字段与中文说明以同一配置声明导出的 Schema 为准：

```sh
magumu config schema --out /tmp/magumu-config.schema.json
magumu config schema --component keymap --out /tmp/magumu-keys.schema.json
magumu config check --config /绝对路径/config.json
magumu config check --component keymap --config /绝对路径/keys.json
```

静态校验成功后，用当前 TUI 的候选、通知与请求结果确认运行时能力。
配置分层、Schema 关联及重载范围见[配置指南](CONFIGURATION.md)。

可选模块的可用性取决于实际安装与装配，扩展工具还须经过角色及权限选择。
组件加载、替换与退役见[动态组件](../../app/components/README.md)，
Lua 工具的运行支持见[Lua 语言组件](../../language-lua/README.md)。
MCP/ACP 外置模块的安装与配置由其专门指南维护，本页聚焦宿主已接通的交互入口。
