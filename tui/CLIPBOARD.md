# 文本剪贴板

`ui.clipboard/v1` 是独立受管服务，由 DesktopSession 装配。
`components::clipboard::ClipboardClient` 为生成客户端，调用均经 core 租约。

- `write_text(String) -> Result<(), ClipboardError>` 写入原始 UTF-8 文本
- `read_text() -> Result<String, ClipboardError>` 读取平台文本，供显式粘贴动作使用
- 外层为组件调用错误，内层为上述领域结果
- 单次上限 1MiB，后端最多等待两秒，失败回收子进程
- `ClipboardError` 明确区分 Unavailable、TooLarge、BackendFailed、Timeout、InvalidUtf8

Linux 按显示环境使用 `wl-copy`/`wl-paste` 或 `xclip`，macOS 使用
`pbcopy`/`pbpaste`，Windows 使用固定 PowerShell 命令及 UTF-8 标准输入。
正文只进入管道，不拼接 shell 命令或记录日志。当前平台实测范围是 Linux。

终端 OSC52 读取关闭，当前平台服务不会自动发送终端控制序列。
调用者在写入失败时保留自己的选区或寄存器状态。
