# next_tui

面向多个本地 agent 的 Ratatui/Crossterm 全屏调度台

```sh
cargo run -p next-agents -- --memory
```

左栏选择 agent，主区域在对话、任务调度、统一收件箱和运行时能力之间切换。每个 agent 保留独立输入草稿、输入历史、滚动位置和未读计数；后台执行不抢焦点

## 按键

| 按键 | 操作 |
|---|---|
| Alt+1 / Alt+2 / Alt+3 / Alt+4 | agent / 任务 / 收件箱 / 运行时 |
| Alt+Up / Alt+Down | 切换 agent |
| Enter / Alt+Enter | 提交 / 换行 |
| Tab | 补全命令或 `@relative/path` |
| Up / Down | 多行内容中移动光标，其他情况浏览输入历史 |
| PageUp / PageDown | 滚动对话或详情；离开底部前自动跟随实时输出 |
| F5 / F6 / F7 / F8 | 工具记录 / 最近文件差异 / 摘要 / 提示词快照 |
| F9 | 命令面板与参考 |
| Esc | 关闭详情面板 |
| Ctrl+C | 草稿非空时清空，否则取消当前 agent 的 Run |
| Ctrl+D | 关闭并退出 |

### 斜杠命令候选

在输入框键入 `/` 会在上方弹出候选列表，显示命令和中文说明，底部显示当前项的参数用法。继续输入前缀可实时过滤，例如 `/mo` 只匹配 `/model`

- ↑/↓ 选择候选，支持首尾循环
- Tab 或 Enter 只把选中命令填入输入框，并追加空格，不执行
- 输入参数后再按 Enter 提交；无参数命令补全后再按一次 Enter
- Esc 关闭候选，保留草稿；继续修改命令前缀时重新显示
- 开始输入参数、多行内容或在命令中间编辑时，不显示命令词候选，不抢占原编辑和历史操作

候选状态随各 agent 草稿独立保存，F9 命令面板使用同一份命令目录。`@path` 文件补全继续使用 Tab

括号粘贴原样插入多行内容，不自动发送。输入视口跟随光标。`@path` 附加工作区 UTF-8 文件，每个最多 64 KiB，总计最多 128 KiB，路径必须通过当前工作区边界检查

## 调度命令

```text
/agent 审查员 reviewer demo /path/to/workspace
/task 实现功能 | 测试通过且行为已验证
/taskdep 3 审查已完成的实现
/assign 3 2
/pause 3
/resume 3
/cancel 3
/handoff 3 5
/accept 3
/rework 3 补充回归测试
/stop 2
/start 2
/worktree /path/to/new-workspace
```

普通文本创建任务并排入当前 agent 队列；`/task` 只创建未分配任务。任务命令携带已观察修订号，发生竞争时报告冲突，不覆盖其他执行者修改。`/worktree` 创建 Git/Jujutsu 工作区，不合并结果

任务视图用 Up/Down 选择，a/p/r/x 分别验收、暂停、恢复或取消。执行结束与用户验收是不同状态

## 交互与能力

```text
/answer 12 allow
/answer 12 deny
/answer 13 补充需求
/send 5 请检查最新变更
/model provider-name
/role app/roles/reviewer.json
/load app/tools/greet.json
/unload lua.greet
/compress
/rebuild
```

收件箱用 y/n 处理授权，自由文本问题使用 `/answer`。请求显示 agent、任务及精确参数。已取消或过期请求的迟到回答会被拒绝

角色变更影响后续提示词和实时工具权限检查。新工具只对显式允许它的角色可见。Alt+4 查看工具代次和权限；Lua 内核 fiber 存在时可查看其状态和阻塞原因。F8 查看角色规则、实际请求提示词与工具快照；F7 查看压缩范围和来源摘要值，不删除原始对话

工具卡片区分执行中、完成、取消和失败。对话中的长工具结果默认折叠，并解析文件内容中的换行；F5 展示参数、有界进度和完整保留的适配器结果。F6 比较最近补丁的预期内容和替换内容，是前后差异显示，不是版本管理合并

对话滚动使用 Ratatui 实际换行后的行数，自动跟随底部时保留最终回复和完成或失败状态。执行期间区分生成、工具调用、等待交互及上下文压缩，压缩不伪装成空闲

## 自定义按键

默认不绑定 F1～F4，保留给终端或外部程序。自定义配置中的 agents、tasks、inbox、runtime 动作与 Alt+1～Alt+4 使用相同语义

```json
{"Ctrl+j":"newline","F10":"quit","Ctrl+p":"palette"}
```

```sh
cargo run -p next-agents -- --keys app/keys.example.json
```

动作标识保留为：send（发送）、newline（换行）、cancel（取消）、quit（退出）、agents（agent 视图）、tasks（任务）、inbox（收件箱）、runtime（运行时）、palette（命令面板）。物理按键支持 Ctrl/Alt/Shift 修饰键、单字符、Enter/Tab/Esc 及 F 键。未知动作和非法按键属于配置错误

## 绘制与终端保证

正文、代码和差异使用语义颜色，不依赖颜色也能读懂状态标签。合并模型事件，最多每秒绘制 30 次。命令异步执行，耗时工作区操作不阻塞键盘。终端过窄时显示明确的调整尺寸提示

正常退出先等待命令请求和 agent 关闭，再恢复终端。panic hook 与 RAII 守卫在错误或 panic 路径恢复 raw mode、粘贴模式、备用屏幕和光标

自动测试覆盖 Ratatui 缓冲区、Unicode 编辑器、严格按键映射，以及真实 Linux PTY 中的多 agent、粘贴、验收、窗口缩放、取消和 panic 恢复。授权 PTY 还验证本地 HTTP 模型请求写入、收件箱授权、真实文件修改与模型续跑
