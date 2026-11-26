# 图片与 Responses

Provider 的 `adapter` 可选择 `openai-responses`，`endpoint` 必须是完整的
生成地址，例如 `https://api.openai.com/v1/responses`。内置 Adapter major 为 3，
与应用配置的 `version: 2` 无关

```json
{
  "name": "vision",
  "model": "remote-model-id",
  "context_length": 128000,
  "max_output_tokens": 4096,
  "input_modalities": ["text", "image"]
}
```

只有模型声明和 Adapter 同时支持图片才发送；未知能力按纯文本处理，明确报错，
不静默丢图或进行 OCR。Chat Completions 和 Responses 均接受图片输入

## 输入

在可编辑输入窗口按 `Alt+v` 显式读取剪贴板图片，`Alt+Backspace` 删除最后一张。
可以在独立 version1 Keymap 中重绑 `edit.paste_image`、`edit.remove_image`。
终端普通粘贴与 bracketed paste 仍是文字，普通路径文字不会触发文件读取

Linux 有 Wayland 环境及 `wl-paste` 时优先使用它；否则使用 X11 与 `xclip`。
后端先查询 MIME，再读取 PNG/JPEG/WebP，不执行 shell。
macOS 使用 Swift/AppKit 后端，需系统 Swift 工具；Windows 使用
Windows PowerShell 的 STA/Forms 后端。两者只输出 PNG 字节，缺工具明确失败。
这两个后端尚未实机验证，不能宣称跨平台验收通过

同一个编辑 Buffer 的多个窗口共享附件草稿；不同 agent 的输入草稿独立。
失焦与关闭某个窗口不会提交图片，Esc 取消在途读取并保留已加入草稿的图片。
Ctrl+C 清空非空草稿（包括图片），无草稿时继续沿用取消当前 Run 的行为。
只有提交普通 prompt 或 `/task` 后，引用才转移到任务和消息历史。
未提交的草稿是进程内状态，退出应用不保存；历史导航不伪造图片恢复。
输入区显示图片类型、尺寸和字节数，不直接渲染像素

## read 与存储

`fs.read` 按文件签名识别图片，扩展名不参与能力判断。
工作区路径、符号链接边界与工具权限检查沿用原服务。
文字仍接受至多 1MiB UTF-8；图片至多 8MiB、8192×8192 且面积不超过
16Mi 像素，解码分配上限 64MiB；仅接受静态 PNG/JPEG/WebP，动画明确拒绝。
当前不自动重采样，超限直接报错

工具图片通过类型化内容进入下一轮模型请求。
Responses 使用 `function_call_output.output` 内容块；Chat 保留原 tool 配对，
在完整工具结果批次之后追加注明调用来源的 user 图片输入

附件保存在 `$XDG_STATE_HOME/next-agents/attachments`，默认
`~/.local/state/next-agents/attachments`，按 SHA-256 去重。
macOS 使用 `~/Library/Application Support/next-agents/state/attachments`，
Windows 使用 `%LOCALAPPDATA%/next-agents/state/attachments`。
历史只存 MIME、尺寸、大小、来源和摘要引用，不存 base64。
读回时验证文件类型、字节数、摘要和解码结果；缺失或损坏不会被忽略。
当前单存储上限 256MiB/4096 项，单请求最多八张图。
宿主可注入独立根；`AttachmentStore::collect` 只根据调用方提供的完整
历史与草稿引用集合、宽限期显式清理孤立文件，不在启动时自动删除附件

图片采用每个 512×512 瓦片 1024 token 的保守输入估算，实际 usage 以供应商为准。
大图超预算时明确拒绝，不把引用描述长度当作全部图片成本

## Responses 历史与隐私

默认 `store:false` 并重放完整历史，不依赖 `previous_response_id`、后台生成、
WebSocket 或服务端会话。没有 `[DONE]` 的真实 `response.completed` 可以成功；
EOF 缺少终态、failed、incomplete 和取消保持明确失败分类。
只有 completed 且工具 JSON 完整才发布可执行调用

推理 summary 与最终正文分别保存。Journal 同时保存下一轮需要的 opaque
加密推理、item ID、call ID；这些字段不写入普通正文或诊断日志，Debug 隐去内容。
它们仍是隐私数据，历史文件应按对话历史保护。
状态绑定 Adapter/Provider/endpoint/远端模型；切换到不兼容模型或 Chat 时明确拒绝，
不把旧推理状态发送给其他供应商。清理历史的恢复投影同时隐藏图片与 opaque 字段

缓存读取包含在 input 总量内，推理 token 包含在 output 总量内，均为绝对快照，
不额外重复计入请求用量。重试、并发、取消和首事件后禁止重放沿用宿主服务
