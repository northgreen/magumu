# 应用装配

包名和二进制名 `next-agents`。main.rs 负责单线程 Tokio 与 LocalSet、严格配置加载、模型适配器注册、内置工具注册守卫、日志恢复，以及 TUI 或无界面模式选择

默认使用离线 DemoModel，不请求外部服务。真实 HTTP 端点和 API 密钥环境变量名必须显式配置；不得把密钥值写入示例、历史或文档

默认按规范化工作区在用户状态目录保存数据，依次使用 XDG_STATE_HOME、LOCALAPPDATA、HOME/.local/state。--journal 覆盖路径，--memory 禁用磁盘持久化，两者互斥

示例位于 config.example.json、roles/、prompts/、tools/greet.json 和 keys.example.json。提示词路径相对于配置或角色文件，不相对于进程工作目录

无界面模式不静默批准权限请求。失败或取消返回非零；超时或错误时始终 shutdown 引擎。TUI 要求终端输入输出，重定向时使用 --headless

真实终端回归：`cargo build -p next-agents && python3 app/tests/pty_smoke.py`。脚本创建临时工作区和日志，通过真实 PTY 粘贴、窗口缩放及按键验证任务状态和终端标志，并清理临时文件与进程

`python3 app/tests/pty_approval.py` 额外启动本地 HTTP 模型，在真实收件箱中授权文件修改，并检查文件内容和恢复后的模型请求

`python3 app/tests/pty_model_error.py` 独立生成临时配置，验证模型 HTTP 错误在对话中可见，并在切换有效模型后继续回复，不依赖用户配置或真实付费服务

`python3 app/tests/pty_long_output.py` 使用本地模型读取四份长文档，验证工具结果的预算投影、原文保留和最终回复及完成状态的真实终端可见性
