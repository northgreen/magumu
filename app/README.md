# next-agents 应用

本地多 agent 运行时与全屏调度台

## 离线启动

```sh
cargo run -p next-agents -- --memory
```

默认启动离线演示模型。输入任务后调用真实的本地目录读取工具并显示结果；演示模型不提供通用推理

使用 `/agent 审查员 reviewer` 创建第二个 agent；Alt+2 查看和分配任务，Alt+3 处理提问和授权，Alt+1 返回 agent 视图，Alt+4 查看运行时，F9 查看命令。默认不绑定 F1～F4

使用角色专属提示词文件：

```sh
cargo run -p next-agents -- --config app/config.example.json
```

默认按工作区在用户状态目录保存 JSONL 历史。`--journal /path/session.jsonl` 指定文件，`--memory` 禁用持久化。同一日志不能被两个进程同时打开

## 接入真实模型

在配置的 `models` 数组加入：

```json
{
  "name": "provider",
  "endpoint": "https://your-provider.example/v1/chat/completions",
  "model": "your-provider-model-id",
  "api_key_env": "AGENT_MODEL_KEY"
}
```

把 endpoint 换成完整接口地址，model 换成供应商实际模型 ID，在配置之外设置对应环境变量，再创建 agent 或切换模型。新建初始 agent 默认使用第一个已配置模型；恢复的 agent 保留原模型选择

当前适配器只实现 OpenAI 兼容 Chat Completions SSE，不支持 Responses、Anthropic Messages、Gemini 原生格式及非流式 JSON。鉴权使用可选的 `Authorization: Bearer`，不支持自定义鉴权头

授权写入和命令工具前，先以小型只读任务验证供应商的工具调用及流式兼容性。自动测试使用本地模拟 HTTP 服务器，不请求付费服务

## 无界面执行

```sh
cargo run -p next-agents -- --memory --headless --prompt "检查当前工作区"
```

打印结构化任务结果后退出，不自动验收或静默授权。失败、取消和中断返回非零退出码。需要授权时提示使用交互 TUI

## 配置规则

配置采用严格版本 1 JSON。未知字段、重复角色模型或工具、缺失提示词、非法限额及不支持的工具模式关键字均报错

角色在 `system_prompt` 和 `system_prompt_file` 中选择一项。相对提示词路径以配置文件为基准；TUI `/role ROLE.json` 以角色文件为基准。工具列表是精确白名单，write、execute、manage 标志进一步限制能力

命令行选项及参数标识：

```text
--config PATH
--workspace PATH
--journal PATH | --memory
--keys PATH
--headless
--prompt TEXT
--help
```

PATH 表示路径，TEXT 表示任务文本。`keys.example.json` 演示语义按键映射。`tools/greet.json` 是运行时 Lua 工具定义；示例 implementer 角色已显式允许该名称，但必须执行 `/load app/tools/greet.json` 后工具才可见

## 验证

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo build -p next-agents
python3 app/tests/pty_smoke.py
python3 app/tests/pty_approval.py
```

冒烟 PTY 操作真实终端，覆盖双 agent、Unicode 括号粘贴、执行与验收、窗口缩放、取消，以及正常退出和 panic 后的终端标志与备用屏幕恢复

授权 PTY 使用本地回环 HTTP 模型请求文件写入，确认授权前文件未改变，在真实收件箱回答后检查文件内容及模型续跑

参阅[运行时契约](../agent/README.md)和 [TUI 操作](../tui/README.md)
