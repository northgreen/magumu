# 应用装配

包名和二进制名 `next-agents`。main.rs 负责单线程 Tokio 与 LocalSet、严格配置加载、模型适配器注册、内置工具注册守卫、日志恢复，以及 TUI 或无界面模式选择

`components/`提供同一Application中的可信模块清单与管理入口。模型/工具等非UI组件在任务前装配，UI组件在Desktop挂载后装配；headless跳过UI项。模块配置在agent/src/config/components.rs严格校验，路径相对声明文件；app.diagnostics/v2直接返回enabled/dropped/write_errors结构化计数，subscriber守卫仍覆盖整个应用关闭

`python3 app/tests/pty_components.py`先固定并启动app，再单独编译未知原生模型及面板，验证主请求链、命令、同路径重编译替换、卸载、宿主SHA256与终端恢复。模块fixture复用公开agent/TUI DTO和MessagePack ABI v2，不把模块实现链接到宿主；临时构建清单/目录会清理，复用根target且不开debug/incremental

PTY组件测试在宿主进程退出后回收app_late_*包的库、depfile、deps和fingerprint，不清理共享依赖；固定宿主hash验收期间不得并行运行会重新链接app的cargo test/build

`logging.rs` 使用 tracing 的 JSON 层和 tracing-appender 有界后台队列，诊断日志与业务 Journal 分开。默认用户状态目录 next-agents/logs/diagnostic.jsonl，每份5MiB，保留3个备份；跨进程锁保证完整行写入和轮转。CLI支持 --log-dir、--log-level、--no-log，NEXT_AGENTS_LOG 为级别默认值。--memory 不关闭诊断日志

HTTP模型在response_headers/response_body阶段以model_transport_error记录固定原因链、reqwest分类、已收字节/块/帧、残留缓冲与耗时；model_stream_protocol_error区分坏帧和缺少DONE；model_stream_stopped.completed仅在SSE终态验证通过后为真。协议元数据仅固定分类/数值，不记录任意header。model_transport_logging.rs使用本地截断响应/正常EOF/坏SSE/完整流验证事件及脱敏，不引入自动重试

只启用 next_agent、next_agents、next_tui 日志目标，不通过 RUST_LOG 放开 HTTP 依赖。禁止对 Command、Message、ToolCall、配置对象或错误正文整体 Debug/Serialize 记日志；只记录已审核的事件名、身份、数量、状态、错误类型、HTTP状态及耗时。模型密钥在配置加载后登记给最终文件写入器统一脱敏；错误输出的业务正文仍与诊断文件分开。panic 仅记录位置，不记录可能含用户数据的负载

Logging 守卫必须覆盖运行时关闭并在 main 调用 process::exit 前释放；正常及 panic 展开都刷新后台队列。诊断队列饱和允许丢弃，写入失败/丢弃退出时报告计数；不得声称诊断日志具有 Journal 的业务恢复或掉电持久化保证。测试 cargo test -p next-agents --bin next-agents --test logging，覆盖轮转、并发、脱敏、参数和退出刷盘；PTY检查终端无诊断污染及panic日志落盘

默认使用离线 DemoModel，不请求外部服务。真实 HTTP 端点和 API 密钥环境变量名必须显式配置；不得把密钥值写入示例、历史或文档

每个Provider可选timeouts对象：connect_ms/response_headers_ms/read_idle_ms，单位正整数毫秒或null无限，省略使用30s/180s/180s。响应头计时含连接过程，流空闲每块重置，不设置HTTP总时限。应用只接受version2的providers结构，不解析旧根models或全局上下文预算。Adapter按组件目标加载，不在app硬编码协议分支。strict配置与真实TLS握手停滞/延迟响应头/停滞流/持续慢流/无限等待取消测试见agent/tests/model_timeouts.rs

默认按规范化工作区在用户状态目录保存数据，依次使用 XDG_STATE_HOME、LOCALAPPDATA、HOME/.local/state。--journal 覆盖路径，--memory 禁用磁盘持久化，两者互斥

示例位于 config.example.json、roles/、prompts/、tools/greet.json 和 keys.example.json。提示词路径相对于配置或角色文件，不相对于进程工作目录

无界面模式不静默批准权限请求。失败或取消返回非零；超时或错误时始终 shutdown 引擎。TUI 要求终端输入输出，重定向时使用 --headless

真实终端回归：`cargo build -p next-agents && python3 app/tests/pty_smoke.py`。脚本创建临时工作区和日志，通过真实 PTY 粘贴、窗口缩放及按键验证任务状态和终端标志，并清理临时文件与进程

PTY屏幕断言依赖app/tests/requirements.txt中的pyte，通过VT屏幕模型检查增量绘制。验收任务之前应等待最新AwaitingReview及revision实际可见，不绕开Coordinator的过期版本拒绝

`python3 app/tests/pty_approval.py` 额外启动本地 HTTP 模型，在真实收件箱中授权文件修改，并检查文件内容和恢复后的模型请求

`python3 app/tests/pty_model_error.py` 独立生成临时配置，验证模型 HTTP 错误在对话中可见，并在切换有效模型后继续回复，不依赖用户配置或真实付费服务

`python3 app/tests/pty_long_output.py` 使用本地模型读取四份长文档，验证工具结果的预算投影、原文保留和最终回复及完成状态的真实终端可见性

`python3 app/tests/pty_windows.py` 在真实 PTY 中检查共享草稿分割、浮动/关闭、Tab引用、SGR鼠标焦点、模态拦截和resize；窗口操作不能产生模型任务或把草稿写入诊断日志。CLI和授权测试使用临时生成配置，不依赖用户已移动的示例文件或dist中的真实配置

`python3 app/tests/pty_keymap.py`验证严格新版--keys、独立视图Mode、窗口Hydra连续操作和Esc、Bracketed paste及describe-key不执行。pty_components.py还在固定宿主运行后独立编译模块，经ui.actions/v2和Buffer.keymap注册原生动作/F2，核对实际画面和安全退役。完整按键规则见tui/KEYMAP.md
