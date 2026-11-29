Cargo 工作区使用 Rust 2024，resolver 为 3

## 项目规范
每次提交之前必须检查以下项目：

- 单行代码不要超过80字，如果超出则酌情修改
- 要有完善的注释以及文档注释

在工作结束之后要检查：

- 该合并的都合并了
- 临时文件以及无用工作区均已移除

注意应该优先使用合并或者变基来合并子工作区更改而不是复制提交，除非万不得已

## 项目组成
- `acp/`：ACP薄宿主、可唤醒字节传输及真实Run子进程回收；包名`magumu_acp`，边界见`acp/AGENTS.md`
- `acp-protocol/`：SDK无关的ACP拥有型DTO和固定调用声明；包名`magumu_acp_protocol`
- `acp-module/`：官方SDK稳定v1双向协议的独立cdylib；包名`magumu_acp_module`，使用库内专属reactor和原宿主能力
- `core/`：组合内核；包名 `core`，库名 `composition_core`。修改内核语义前阅读 `core/AGENTS.md`
- `example/`：仅通过公开 API 使用内核的可执行示例；包名和默认二进制名均为 `example`
- `dual-components/`：Echo/Greeter、多接口与子图的同源可部署业务；`dual-components-module/` 为其 cdylib 薄入口
- `tool-presenter/`：真实工具展示和 Document 协议的同源实现；`tool-presenter-module/` 为其 cdylib 薄入口
- `compat/`：语言无关的组件定义、本地执行、值和可调用句柄；包名 `composition_compat`
- `host/`：agent与TUI共享的Application组合根、服务装配和调用作用域；包名composition_host
- `compat-macros/`：目标语言无关的ComponentValue派生及component_interface对象/客户端生成；包名composition_compat_macros
- `compat-native/`：稳定C ABI动态模块、异步宿主回调、代码租约及安全卸载；固定宿主加载未知模块验收见tests/dynamic.rs。旧原生Key<S>通过Interfaces::bind_native复用原服务槽，内核能力通过compat::Kernel的通用Object提供
- `compat-lua/`：嵌入式 LuaJIT 后端，使用内置源码构建的 mlua，不启用 send；包名 `composition_lua`
- `language-lua/`：可独立编译的Lua语言支持cdylib，包名composition_language_lua；app和agent正常依赖不链接解释器，须通过backend目标显式装配
- `agent/`：角色、模型与工具循环、上下文、日志和多 agent 协调器；包名 `magumu_agent`。权限与恢复约束见 `agent/AGENTS.md`
- `mcp/`：官方SDK协议边缘、受管服务器会话、工具目录与显式资源/prompt选择；包名`magumu_mcp`，所有工具复用agent Tools，不创建独立Application
- `knowledge/`：独立SQLite项目事实、note、primer、实时授权检索和默认关闭的维护任务；包名`magumu_knowledge`，不修改业务Snapshot；约束见knowledge/AGENTS.md
- `tui/`：Ratatui/Crossterm 全屏调度客户端及独立 Buffer/Window/Tab 框架；包名 `magumu_tui`。框架契约见 tui/src/framework/AGENTS.md，业务适配见 tui/src/workspace/AGENTS.md
- `diagram-worker/`：不依赖agent/TUI的纯Rust Mermaid协议、布局与平台隔离；包名`magumu_diagram_worker`，二进制`magumu-diagram-worker`，与app邻接安装
- `app/`：`magumu` 可执行程序、严格配置、示例和真实 PTY 回归测试
- 根 `Cargo.toml`：成员列表、共享包元数据和依赖版本
- 根 `Cargo.lock`：唯一纳入版本管理的依赖锁文件
- 根 `target/`：共享构建产物，由 Git 忽略

在仓库根目录运行：

```sh
cargo run -p example
cargo run -p example --bin lua
cargo run -p magumu -- --memory
cargo test --workspace
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo build -p magumu -p magumu_diagram_worker --bins
python3 app/tests/pty_smoke.py
python3 app/tests/pty_approval.py
python3 app/tests/pty_windows.py
ast-grep test
ast-grep scan --filter '^rust-component-inline-control-flow$' --report-style short
```

AST结构规则位于rules/，正反例与诊断快照位于rule-tests/，配置入口sgconfig.yml。默认warning扫描组件工厂/回调的大型内联分派和深层闭包；显式--error可作失败门禁，不能用自动fix改资源清理。规则边界见rules/README.md

不要引入成员级锁文件，也不要在 core 中复制可执行示例。根 README 面向使用者；目录约束写入对应 AGENTS.md；示例不得依赖内核私有模块

源码和测试都必须正常分行。tracing!/select!/json!等宏内部不能因rustfmt未展开而保留整段单行：日志每个字段独立，select每个分支展开，配置结构逐字段，测试按准备/触发/断言/回收组织。组件工厂只装配、克隆并转交具名实现；注册、方法分派、清理和复杂投影不能藏在嵌套闭包中。保持原字段、错误类型、取消顺序和断言，不能靠删逻辑或缩弱测试提升可读性

开发和测试配置关闭调试符号与增量编译，以限制磁盘占用。不要擅自重新启用数 GB 的缓存

用户文档及角色提示词文档统一使用中文，保留代码标识符、命令、配置字段名和必要的协议原文。文档应描述当前实现，不保存过程汇报

应用与独立Keymap配置均为严格无版本JSON，拒绝根version及Provider.adapter_version。Provider按实际发布的Adapter名称唯一解析major，同名多major明确报歧义；组件目标、机器发布物、ABI与contract保留协议版本。providers定义连接策略和Model预算；样例与测试同步迁移。模型测试只用本地回环服务器，密钥只引用环境变量，日志默认位于项目之外的用户状态目录
