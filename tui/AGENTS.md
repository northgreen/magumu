# 多 agent TUI

包名 `next_tui`，使用 Ratatui 0.30、Crossterm 0.29，是 next_agent::Client 的全屏客户端。UI 与脚本在同一 LocalSet 合作执行，不把解释器移到绘制线程

主视图默认使用 Alt+1～Alt+4，分别对应 agent、任务、收件箱和运行时，不绑定 F1～F4。自定义语义映射、界面提示和 PTY 测试必须保持一致

- `lib.rs`：终端生命周期、有界异步命令提交、输入事件时钟循环和按键动作
- `state.rs`：界面投影、独立草稿历史滚动未读、受检斜杠命令和文件附件
- `editor.rs`：UTF-8 与字素簇感知编辑器、多行光标移动
- `render.rs`：主视图、工具差异摘要提示词详情、Markdown 与代码语义样式、输入视口
- `render/panels.rs`：任务、收件箱和运行时检查面板
- `bindings.rs`：经校验的物理按键到语义动作映射

先订阅再获取快照，事件缺口时刷新。合并事件，每秒最多绘制 30 次。界面不能乐观宣称业务成功。输入为空时 Ctrl+C 使用 CancelCurrent，不依赖可能过期的 agent.current 缓存

模型与工具输出均为数据，不直接打印到终端。附件经工作区路径及大小校验。后台 agent 只更新标记，不改变焦点；各自保留编辑器与对话滚动

正常与 panic 路径均恢复 raw mode、括号粘贴、备用屏幕和光标。仅调试构建可用的 NEXT_AGENTS_TEST_PANIC 用于真实 PTY 恢复回归，不得引入发布行为

运行 `cargo test -p next_tui` 验证缓冲区、编辑器和按键。先 `cargo build -p next-agents`，再 `python3 app/tests/pty_smoke.py` 验证终端。当前 PTY 针对 Unix/Linux，未实际运行不能宣称 Windows PTY 已验证

`python3 app/tests/pty_approval.py` 验证本地模型流 → 收件箱授权 → 真实工作区修改 → 模型续跑。不得把模型、邮件或工具的控制字符作为原始终端转义序列输出
