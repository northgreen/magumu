# magumu 应用

本地多 agent 运行时与全屏调度台

## 使用导航

- [交互工作流](../../doc/dev/app/WORKFLOW.org)：角色、模型与思考等级、插话、两级 Esc、
  内部子任务、清理会话、Keymap、外部编辑器和预设。
- [配置与 Schema](../../doc/dev/app/CONFIGURATION.org)：无版本 JSONC、分层与严格来源校验。
- [VCS 工作区](../../doc/dev/agent/VCS.org)：Git/JJ 提供者、授权与回收边界。
- [能力组](../../doc/dev/agent/CAPABILITIES.org)与[工具权限](../../doc/dev/agent/PERMISSIONS.org)。
- [提示词预设](../../doc/dev/app/PROMPT_PRESETS.org)与[界面语言](../../doc/dev/app/LOCALIZATION.org)。
- [动态组件](components/README.md)与[Lua 语言支持](../language-lua/README.md)。

安装及 `make install` 入口见[项目说明](../../README.org)。
可选协议模块的安装细节由对应模块指南维护。

界面默认中文，提交 `/language en-US` 切换英文，`/language zh-CN` 切回。
消息覆盖、交互显示范围和模型原文边界见[界面语言](../../doc/dev/app/LOCALIZATION.org)

独立网络审计默认保存脱敏生命周期元数据到用户状态目录`network-audit/`，
与`--no-log`分离。用户JSONC配置字段`network_audit`支持`mode`（默认
`best_effort`，可选`required`）、`max_records`（默认1024，1..4096）与
`retention_ms`（默认86400000，1..604800000）。required模式在开始记录
保存失败时拒绝发送请求；best_effort继续业务并累计可查询缺口。
审计接口与准确覆盖边界见[网络审计](../../doc/dev/agent/NETWORK_AUDIT.org)。
`capture.enabled`显式开启后，`mode=body`保存脱敏普通正文和完整工具参数，
`mode=structure`只保留字段形状；`purposes`必须限定用途。默认关闭内容采集。
`/inspect network`列请求，`body ID PART`分页读取，`export ID /绝对路径`
创建0600脱敏JSONL；检视和导出均不会增加HTTP请求。

模型流异常可在诊断日志中查看`model_transport_error`：phase区分响应头与响应体，reason_chain保留脱敏的错误分类链，计数显示中断前收到的字节/块/帧。`model_stream_protocol_error`区分SSE坏帧和缺少DONE，`model_stream_stopped.completed`表示是否验证完整终态。日志不含URL、密钥或正文，不会因记录日志自动重试请求

agent和TUI统一由core装配，支持配置与运行时加载Lua/原生模型、工具、内容和命令。清单格式、依赖授权、替换与卸载见[动态组件指南](components/README.md)

语言支持本身也由组件提供。宿主不链接Lua；使用Lua脚本或工具时先构建并装配`composition_language_lua`，配置及生命周期见[语言支持指南](../language-lua/README.md)。只运行内置HTTP模型或原生组件不需要Lua运行时

## 离线启动

先构建应用和Mermaid隔离worker：

```sh
cargo build -p magumu -p magumu_diagram_worker --bins
```

两者须位于同一目录。分发时在仓库根目录运行对应平台的打包入口：

```sh
sh packages/app/package.sh /path/to/install
```

```powershell
pwsh -File packages/app/package.ps1 -Destination 'C:\Apps\magumu'
```

两个入口都构建并安装应用、worker、官方模块、推荐配置、Schema和配置参考文档。
默认使用release；设置`MAGUMU_PROFILE=dev`选择开发构建，产物位于
根`target/debug/`。worker缺失会明确错误并显示图表原文；更新时须同时
替换应用与worker，协议和可信路径要求见[图表指南](../../doc/dev/tui/MERMAID.org#构建与使用)

### 发行构建目标

源码发行规格[`distribution.json`](distribution.json)使用严格JSON，`format`为2。
顶层`build_targets`逐项声明`package`、`kind`和`name`，`kind`接受
`bin`、`lib`或`example`。[构建解析器](distribution_build.py)核对真实Cargo
metadata中的包、目标种类与crate-type；未知字段、重复、缺失、歧义及种类错配
均返回显式错误。

MCP、VCS和文档格式的业务库为rlib，ABI入口位于各包`module.rs`，作为独立
cdylib example构建。在工作区根单独构建模块：

```sh
cargo build -p magumu_mcp --example magumu_mcp_module
cargo build -p magumu_vcs_provider --example magumu_vcs_module
cargo build -p magumu_document_formats --example magumu_document_formats_module
```

开发模块从共享`target/debug/examples/`读取；`--profile release`从
`target/release/examples/`读取。普通lib和二进制位于对应profile目录，
自定义profile使用同名目录。打包器按目标逐项构建，并将动态库复制到安装根
`modules/`；模块名与平台库名保持原约定。安装用`release-manifest.json`
保持format 1，模块记录仅含`name`、`role`、`interface`及`path`。

Echo/Greeter采用相同rlib/example布局，构建与运行见
[双部署示例](../dual-components/README.md)。固定宿主回归的模块仍在宿主固定后
通过独立临时cdylib fixture编译，保留宿主摘要验证。

### 启动应用

```sh
cargo run -p magumu -- --memory
```

此命令打开调度台；无模型时保留配置引导，生成返回 `NoAvailableModel`。接入方式见[模型目录](../../doc/dev/app/MODELS.org)，`--memory` 仅表示使用内存历史

使用`/agent 审查员 reviewer`创建第二个agent；Alt+2查看任务，Alt+3处理授权，
Alt+1返回agent视图，Alt+4查看运行时，Alt+x/F9打开全局Action面板。
Browse下冒号也可进入；Tab补全、Enter执行。默认保留F1～F4空闲。
`/task 目标|验收标准`创建显式任务；`/inputs`查看忙时FIFO待发项，
`/withdraw`撤回最新项；活动主Run中`/btw 问题`创建只读快照支线。
`/quit`沿正常关闭链退出。完整操作见[工作流](../../doc/dev/app/WORKFLOW.org)。

模型超时故障转移、`/thinking`、插话、Esc、内部子任务及 `/clear` 的
行为与配置见[模型与运行控制](../../doc/dev/app/RUN_CONTROL.org)

布局由 Buffer、Window 和 Tab 管理。Ctrl+W 后接 v/s 分割共享内容，w 切焦点，f 切平铺/浮动，c 关闭视图，t 创建 Tab，n/p 切 Tab，i 回到输入，m 打开模态收件箱。窗口可以展示任意已注册 Buffer；共享文本不共享滚动和光标。详见 [窗口操作](../tui/README.md#窗口与-tab)

使用角色专属提示词文件：

```sh
cargo run -p magumu -- --config packages/app/config.example.json
```

默认按工作区在用户状态目录保存 JSONL 历史。`--journal /path/session.jsonl` 指定文件，`--memory` 禁用持久化。同一日志不能被两个进程同时打开

项目事实、note、primer与会话原文检索使用独立SQLite；后台模型维护默认关闭，必须显式配置开启。工具白名单、项目权限、费用准入与`/knowledge-status`见[项目知识与维护](../../doc/dev/app/KNOWLEDGE.org)

## 自动授权

所有工具调用统一检查权限；默认需要确认的操作保持人工批准。可信用户可配置字段允许/拒绝，或开启YOLO和Legacy正则自动批准。明确拒绝先于YOLO，角色、任务、工作区及代次硬边界保持。完整字段格式、默认/null/regex语义与转换示例见[统一工具权限](../../doc/dev/agent/PERMISSIONS.org)

```text
/yolo                       查看当前agent状态
/yolo on                    当前agent自动批准
/yolo off                   当前agent恢复人工确认
/yolo on --agent 2          指定agent
/yolo on --workspace        当前应用工作区的所有agent默认自动批准
/yolo off --workspace       关闭工作区默认YOLO

/approve add fs.patch "path":"notes/[a-z0-9_-]+\.md"
/approve list
/approve remove 123
/approve clear
/approve --workspace add process.exec ^\{"args":\["--version"\],"program":"cargo"\}$
/approve --workspace list
/approve --agent 2 clear
```

`/yolo`范围参数放在on/off/status之后，`/approve`范围参数放在add/list/remove/clear之前；不指定时使用当前agent。工作区on/off同时重置已有agent的局部开关，所有agent及随后创建的agent使用该值；之后仍可为单个agent单独开关。正则规则独立叠加：YOLO关闭不等于删除规则，需要`/approve clear`清除当前agent规则，并按需`/approve --workspace clear`清除共享规则

规则使用精确工具名称，正则匹配该次调用的紧凑JSON参数；键按名称排序，字符串保留JSON转义。匹配任意子串即批准；完整限制请显式加`^`和`$`。正则尾部按原文读取，**不加shell外层引号也不使用`/regex/`分隔符**；空格和反斜杠原样保留。上述process.exec规则仅匹配`{"args":["--version"],"program":"cargo"}`，不会把program/args拼接成命令字符串。Rust regex语法不支持环视和反向引用，无效、过长或过于复杂的表达式会明确拒绝；每范围最多128条

策略随Journal恢复，重启后继续生效；状态栏显示当前agent的YOLO状态和有效Legacy规则数。`/approve list`显示旧正则规则，`/permission list`和`/permission explain`显示字段策略及脱敏检查。自动批准在工具记录的approval字段保留来源和修订，诊断日志省略正则及工具参数

开启或添加匹配规则会重新处理仍有效的待批准请求。等待工作区锁时关闭YOLO或删除匹配规则，真正执行前会再次检查并拒绝过期自动批准；已经执行的副作用不会回滚。普通人工批准仍仅对应本次调用

## 接入真实模型

配置采用Provider和Model分层；在根`providers`数组加入：

```json
{
  "name": "provider",
  "adapter": "openai-chat-completions",
  "endpoint": "https://your-provider.example/v1/chat/completions",
  "api_key_env": "AGENT_MODEL_KEY",
  "timeouts": {
    "connect_ms": 30000,
    "response_headers_ms": 180000,
    "read_idle_ms": 180000
  },
  "models": [
    {
      "name": "fast",
      "model": "your-provider-model-id",
      "context_length": 131072,
      "max_output_tokens": 8192,
      "output_reserve": 8192,
      "output_limit": null
    }
  ]
}
```

把endpoint换成完整接口地址，model换成供应商实际模型ID，在配置之外设置对应环境变量。agent通过`provider/fast`选择模型。Adapter是组件发布的API type；Provider管理连接/鉴权/超时/重试/配额，Model管理身份、上下文和输出预算。完整严格配置、动态Adapter接入和重试边界见[Provider指南](../../doc/dev/app/PROVIDERS.org)

timeouts可省略，默认值如上，单位毫秒。connect_ms限制DNS/TCP/TLS建连；response_headers_ms限制从发起请求到收到响应头的等待（含建连，所以两个限制可能先后触发）；read_idle_ms限制收到响应头后等待下一个数据块的空闲时间，每次收到数据重新计时，不包含本地消费/绘制耗时。没有固定请求总时限，持续流式输出不会因为总耗时超过三分钟而中断

每一项都可单独设为null，表示该项无限等待；要取消全部HTTP等待时限，使用`"timeouts":{"connect_ms":null,"response_headers_ms":null,"read_idle_ms":null}`。省略字段沿用默认值，null与省略不同；0、负数、小数、未知字段和无效超大时限会被拒绝。无限等待仍可主动取消，其他业务预算保持独立。修改模型配置后重启程序生效

内置 Adapter 支持 OpenAI 兼容 Chat Completions 和 Responses 流式接口；
其他协议通过 Adapter 组件接入。准确名称、参数及输出预算见
[Provider 指南](../../doc/dev/app/PROVIDERS.org)。

授权写入和命令工具前，先以小型只读任务验证供应商的工具调用及流式兼容性。自动测试使用本地模拟 HTTP 服务器，不请求付费服务

## 无界面执行

```sh
cargo run -p magumu -- --memory --headless --prompt "检查当前工作区"
```

打印结构化任务结果后退出，不自动验收或静默授权。失败、取消和中断返回非零退出码。需要授权时提示使用交互 TUI

## 配置规则

全局与可信项目的自动分层、标准系统目录、AGENTS.md/APPEND_SYSTEM.md、来源查询与启动指令快照见[配置与项目指令](../../doc/dev/app/CONFIGURATION.org)

用户配置使用无版本 JSONC，支持行块注释和尾随逗号，严格拒绝嵌套重复键、
未知字段与非法 null；模型预算在 Provider 内的 Model 定义中指定。
未知字段、重复键、重复角色/Provider/模型或工具、缺失提示词和非法限额均报错。
字段类型、默认值及约束以[配置 Schema](../../doc/dev/app/CONFIGURATION.org#schema与编辑器文档)
为准。

根`tool_retention`按精确工具名配置最近保留调用数，例如`{"fs.read":2,"ctx_expand":1}`。
省略为空表，值只接受`0..1024`整数；Prepare与Historian共用策略，整批工具弧保护，
不扩大硬预算。严格格式和pending/applied语义见[项目知识指南](../../doc/dev/app/KNOWLEDGE.org#每工具投影保留策略)

根`theme`字段采用严格结构`{"theme":"frappe","color_mode":"auto","overrides":{}}`。默认使用宿主内置Frappe；官方theme-module激活后向ui.theme_registry/v1注册latte/mocha/macchiato/legacy，列表、补全与选择共用宿主注册表。主题名称接受1～128字节ASCII字母、数字或`_.-`，实际可用性在运行时校验；保留名provider显式选择v2/v3实时提供者。全局/可信项目分层保留来源，同名高亮assignment整体替换。当前注册主题随组件退役时，宿主保留覆盖与颜色模式，经编译和CAS复核回到frappe。颜色能力、palette/groups覆盖、注册回执与重载语义见[主题指南](../../doc/dev/tui/THEMES.org)。Mermaid图表由agent Markdown闭合围栏自动生成，支持mindmap等类型，失败保留明确错误与原文，见[图表指南](../../doc/dev/tui/MERMAID.org)

角色在 `system_prompt` 和 `system_prompt_file` 中选择一项。相对提示词路径以配置文件为基准；TUI `/role ROLE.json` 以角色文件为基准。工具列表是精确白名单，write、execute、manage 标志进一步限制能力

命令行选项及参数标识：

```text
--config PATH
--model PROVIDER/MODEL
--trust-project
--config-sources
--instruction-sources
--workspace PATH
--journal PATH | --memory
--keys PATH
--headless
--prompt TEXT
--help
```

## 运行诊断日志

使用 `tracing`、`tracing-subscriber` 和 `tracing-appender`，与用于会话恢复的业务 Journal 分开。默认记录 info 及以上级别，后台写入 JSONL 文件，不向 TUI 的 stdout/stderr 输出诊断事件

默认路径是系统状态目录下的 `logs/diagnostic.jsonl`；Linux 使用 XDG_STATE_HOME，macOS/Windows 使用各自系统目录，详见[目录表](../../doc/dev/app/CONFIGURATION.org#系统目录)。Linux 常见位置为：

```text
~/.local/state/magumu/logs/diagnostic.jsonl
```

可指定目录和级别：

```sh
cargo run -p magumu -- --config dist/config.example.json \
  --log-dir /tmp/magumu-logs --log-level debug
```

- `--log-dir PATH`：指定诊断目录
- `--log-level off|error|warn|info|debug|trace`：设置本项目日志级别
- `MAGUMU_LOG=debug`：环境变量设置默认级别，命令行优先
- `--no-log`：完全关闭诊断文件，与 `--log-dir` 互斥
- `--memory` 只关闭业务历史持久化，诊断日志独立控制；完全不落盘使用 `--memory --no-log`

性能定位可显式设置 `MAGUMU_PERF=1`：记录累计core扫描次数及按方法聚合的
输出校验耗时/遍历节点数，方法表最多256项，按调用次数的幂次采样。
配合 `--log-level debug` 还可查看历史受检复用、模型事件批次及实际准备工作
开始/退出的配对计数。只记录身份和数量，性能计数默认关闭。

每条事件含时间、级别、模块目标和进程 PID。任务和工具事件带 agent/task/run 身份；异步模型请求保留 Run span，并包含请求序号、模型标识、耗时和 HTTP 状态。记录调度确认或拒绝、执行阶段、授权等待与回答、工具结果状态、上下文预算与压缩、Journal 恢复及关闭。debug 增加阶段和预算信息，不逐 token 写日志

诊断日志不记录系统提示词、用户消息、工具参数与正文、模型输出、API 密钥、原始 URL 或服务端错误正文。已配置模型的密钥还会在写文件前统一脱敏，包括 JSON 转义和嵌套字段。HTTP 错误保留状态与错误类型，完整业务错误仍通过界面和 Journal 查看。即使使用 trace，也不启用第三方 HTTP 依赖的详细请求日志；本应用不使用 RUST_LOG 开放依赖目标

当前文件达到 5 MiB 时按完整事件轮转，最多保留 `.1`～`.3` 三个备份，总量约不超过 20 MiB。多个应用进程通过独立锁文件协调写入与轮转。Unix 新目录权限为 0700，新文件为 0600；已有目录权限不擅自修改

后台队列最多 1024 条消息，饱和时允许丢弃诊断日志以保持执行和输入响应；这不影响独立的业务 Journal。正常退出及 panic 展开时刷新后台队列；写入失败或队列丢弃会在终端恢复后的退出路径报告计数。强制杀进程或掉电不保证诊断日志完整，后续写入会清掉未完成的末条记录；业务恢复仍依赖 Journal

PATH 表示路径，TEXT 表示任务文本。`keys.example.json` 演示语义按键映射。`tools/greet.json` 是运行时 Lua 工具定义；示例 implementer 角色已显式允许该名称，但必须执行 `/load packages/app/tools/greet.json` 后工具才可见

## 验证

```sh
cargo test -p magumu --test distribution
python3 packages/app/tests/distribution_build_contract.py
python3 packages/app/tests/distribution_inventory.py
cargo clippy --workspace --all-targets -- -D warnings
cargo build -p magumu -p magumu_diagram_worker --bins
python3 packages/app/tests/pty_smoke.py
python3 packages/app/tests/pty_approval.py
python3 packages/app/tests/pty_model_error.py
python3 packages/app/tests/pty_long_output.py
python3 packages/app/tests/pty_sources.py
cargo test -p magumu --bin magumu --test logging
```

跨工作树共用target的展示验收（内嵌原生模块编译，只锁外层）：

```sh
rtk proxy flock /tmp/magumu-integration-cargo.lock \
  python3 packages/app/tests/pty_presentation.py
```

可用`CARGO_TARGET_DIR`指定共享target。它实际发送两次本地HTTP请求，核对冻结指令来源、流式Mermaid/mindmap、主题覆盖和VT颜色、源码开关、窄窗口、错误回退，并在固定宿主运行后编译/替换/卸载renderer；不会连接付费服务

冒烟 PTY 操作真实终端，覆盖双 agent、Unicode 括号粘贴、执行与验收、窗口缩放、取消，以及正常退出和 panic 后的终端标志与备用屏幕恢复

授权 PTY 使用本地回环 HTTP 模型请求文件写入，确认授权前文件未改变，在真实收件箱回答后检查文件内容及模型续跑

来源回归使用隔离 HOME/XDG，检查来源视图与终端恢复；instruction_requests.rs 使用本地 HTTP 检查 Agent 创建时冻结指令，文件修改后既有 Agent 继续使用原内容，新建 Agent 取得新内容

参阅[系统架构](../../doc/dev/overview/ARCHITECTURE.org)、[会话协议](../../doc/dev/agent/PROTOCOL.org)和 [TUI 操作](../tui/README.md)
