# 文本剪贴板

`ui.clipboard/v1` 是独立受管服务，由 DesktopSession 装配。
`components::clipboard::ClipboardClient` 为生成客户端，调用均经 core 租约。

- `write_text(String) -> Result<(), ClipboardError>` 写入原始 UTF-8 文本
- `read_text() -> Result<String, ClipboardError>` 读取平台文本，供显式粘贴动作使用
- 外层为组件调用错误，内层为上述领域结果
- 单次上限 1MiB，后端最多等待两秒，失败回收直接子进程。
  双向后端并发推进输入和输出，避免大载荷管道背压；纯写后端不等待stdout。
- `ClipboardError` 明确区分 Unavailable、TooLarge、BackendFailed、Timeout、InvalidUtf8

Linux 按显示环境使用 `wl-copy`/`wl-paste` 或 `xclip`，macOS 使用
`pbcopy`/`pbpaste`，Windows 使用固定 PowerShell 命令及 UTF-8 标准输入。
正文只进入管道，不拼接 shell 命令或记录日志。当前平台实测范围是 Linux。

默认不发送OSC52。显式配置`clipboard.osc52: true`后，平台后端失败时，
可通过受管Terminal接口写入终端剪贴板；只发送固定OSC52设置操作，
不查询剪贴板，最大UTF-8载荷64KiB。终端自身仍可按安全设置拒绝写入，
写出序列仅证明已经交付终端，平台剪贴板最终状态需由终端能力决定。

调用者在写入失败时保留自己的选区或寄存器状态。
输出窗口支持`y`复制阅读内容、`Y`复制触及的Markdown源行；
`Alt+m`切换鼠标捕获，关闭后可使用终端原生选择。
