# 多 agent TUI

包名 `next_tui`，使用 Ratatui 0.30、Crossterm 0.29，是 next_agent::Client 的全屏客户端。UI 与脚本在同一 LocalSet 合作执行，不把解释器移到绘制线程

主视图默认使用 Alt+1～Alt+4，分别对应 agent、任务、收件箱和运行时，不绑定 F1～F4。自定义语义映射、界面提示和 PTY 测试必须保持一致

滚动上限必须使用同一个 Paragraph 换行器的 line_count，不能用字符宽度除以行宽估算，否则长单词和中英混排会遮挡终态。工具正文默认折叠，完整适配器结果留在 F5；Run 的生成、压缩、工具与等待状态分别展示。`app/tests/pty_long_output.py` 验证多份长文档后的最终答案在真实终端可见

- `lib.rs`：终端生命周期、有界异步命令提交、输入事件时钟循环和按键动作
- `state.rs`：界面投影、独立草稿历史滚动未读、受检斜杠命令和文件附件
- `editor.rs`：UTF-8 与字素簇感知编辑器、多行光标移动
- `render.rs`：主视图、工具差异摘要提示词详情、Markdown 与代码语义样式、输入视口
- `render/panels.rs`：任务、收件箱和运行时检查面板
- `bindings.rs`：经校验的物理按键到语义动作映射
- `commands.rs`：斜杠命令目录、前缀过滤、选择与关闭状态；候选及 F9 面板共用目录
- `render/completion.rs`：输入框上方的有界候选浮层、选中说明与参数用法

候选状态属于各 agent 的 Pane。只有输入首个斜杠命令词且光标在末尾时提示；↑↓ 导航，Tab/Enter 仅填入，下一次提交才执行。Esc 保留输入并关闭；参数编辑、粘贴、输入历史及文件补全不能被无条件接管。通过单测和 PTY 验证补全不会触发任务或退出

先订阅再获取快照，事件缺口时刷新。合并事件，每秒最多绘制 30 次。界面不能乐观宣称业务成功。输入为空时 Ctrl+C 使用 CancelCurrent，不依赖可能过期的 agent.current 缓存

模型与工具输出均为数据，不直接打印到终端。附件经工作区路径及大小校验。后台 agent 只更新标记，不改变焦点；各自保留编辑器与对话滚动

模型请求可能在工具调用前失败。对话区必须显示 Run 级错误、部分回复和失败身份，不能仅展示工具错误；失败终态不能只渲染为空闲。HTTP 错误由适配器保留状态码和脱敏的有界正文。`app/tests/pty_model_error.py` 验证真实终端显示 HTTP 400 原因、切换模型后收到流式回复

正常与 panic 路径均恢复 raw mode、括号粘贴、备用屏幕和光标。仅调试构建可用的 NEXT_AGENTS_TEST_PANIC 用于真实 PTY 恢复回归，不得引入发布行为

运行 `cargo test -p next_tui` 验证缓冲区、编辑器和按键。先 `cargo build -p next-agents`，再 `python3 app/tests/pty_smoke.py` 验证终端。当前 PTY 针对 Unix/Linux，未实际运行不能宣称 Windows PTY 已验证

`python3 app/tests/pty_approval.py` 验证本地模型流 → 收件箱授权 → 真实工作区修改 → 模型续跑。不得把模型、邮件或工具的控制字符作为原始终端转义序列输出
