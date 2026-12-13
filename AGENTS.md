# 项目规范
每次提交之前必须检查以下项目：

- 单行代码不要超过80字，如果超出则酌情修改（文档不必强制80字）
- 要有完善的注释以及文档注释
- 文档是否符合用语规范

在工作结束之后要检查：

- 该合并的都合并了
- 临时文件以及无用工作区均已移除

其中临时文件包括为了保证一些结构写的临时验证的脚本

优先使用变基（必要时使用合并）来整合子工作区更改，保持自己产生的变更历史线性化（无论采用何种工作方式，如多工作区等）；仅在万不得已时才复制提交
除非是合并他人的pr

优先验证当前使用平台是否工作合适，对于其他平台的兼容不主动破坏

测试数据优先使用属性测试，仅在复现真实事故时使用固定数据

不可以让任何东西阻塞UI，运行的时候当资源充足时要时刻保证UI流畅

## 项目哲学

组合胜于集成
灵活胜于死板
自由胜于规约
少做胜于多做
一个组件做好一件事情，就像是gnu的工具一样，而组合出来千百种变化
不应因为懒惰而升格错误而导致整体启动失败，而是尽可能正确处理错误
设计要尽可能让agent永恒，而非为agent设置磕磕绊绊
不应让agent永远期盼人类的确认

## 代码哲学

一个模块只干好一件事情
不过度防御，防御断言只在开发期间

## UI设计哲学

UI是给人类看的，应当以人类能够最快获取重要的信息为主
UI上少就是多，键盘能控制胜于让用户动手去指
不适合用边框分割全屏的内容
应当使用更深的背景颜色或者将背景黯淡用来区分弹出的窗口和主内容

## 文档用语规范

不可自设误解，例如：
```
不是A而是B
```
如果此时**上文**没有提到A，那么这句话就是不合格的，正确的做法是不转折只说B
无人误解，谁问你了？？？

不可使用否定排比，例如：
```
展示器不重新读取文件或执行命令，不修改工具终态、授权和原始结果
```
否定排比请改用否定并列句：
```
展示器不重新读取文件或执行命令亦或修改工具终态以及授权和原始结果
```
尽管这种句子可能看起来不完美但是比否定排比更具有可读性

介绍性的文档比如readme应当由浅入深，逐步引导读者理解这个模块等等
项目根readme应当大概介绍这个项目

正面陈述设计与边界，严格禁止防御性免责：先说清模块职责、设计目标、覆盖范围和适用前提，再用客观事实交代边界；严格禁止在正文堆砌“不宣称”“不声称”“不是沙箱”“不构成隔离”或大段连续否定来代替设计解释

面向开发者书写，避免内部流水账与压缩电报体：
- 不将迭代变更记录、PR 验收检查单或平台测试过程汇报直接拼入设计文档
- 不使用缺少主语、未解释内部字段或结构体路径串联的电报体叙述；多组数值配额与限制优先用表格呈现
- 同一专题目录保持文档格式统一（`doc/` 专题统一使用 `.org`），交叉链接的显示文本与目标路径后缀保持一致

保证由浅入深与全局可读性：
- 正文按“定位与设计动机 → 典型用法或最小示例 → 原理与协议细节”展开，把示例前置，把负向校验用例与底层字节细节后置
- 讲清关键架构决策的原因（如模块拆分依据、状态流转与端到端数据链路），使读者能从总览与专题文档建立完整心智模型

## 设计要点

### 架构

- 任何东西都应当是组件，组件之间组合产生整体

### Agent

- 任何设施都是为了agent持续运转存在的而不是给agent理由半路停止或者崩溃
- yolo下用户是无人值守的
- task内是不可因错误停止或者没有声明交付和完成就停止
- 默认的情况是会话会永续，agent也应该有跨会话的记忆
- agent是一个角色而不是工具，task是分配给它的任务，subagnet才是工具人
- 多agent不是subagent，多agent是agent角色分工，而角色的定义应当让agent自己决定而非参考现有的公司架构防止生搬硬套

### UI

- 窗格之间不应该是用边框
- 任何展示到UI上的都应该读者友好
- 禁止在UI文案上叠甲

## 项目指南

### 环境

- Rust 1.90 或更新版本
- C 编译工具链，内置 LuaJIT 需要
- Python 3.11 或更新版本与 pyte，真实 PTY 回归需要

### 第一次运行

```sh
cargo run -p core --example example
cargo run -p core --example lua
cargo run -p magumu -- --memory
```

`--memory` 不写入磁盘历史。没有配置模型时，应用会打开配置引导。
模型、Provider 与凭据见 `doc/dev/app/MODELS.org` 和 `doc/dev/app/PROVIDERS.org`。

### 启动配置与项目信任

配置在应用启动时读取、校验并装配一次，运行期间沿用该快照。配置来源扫描、
watch和reload退出运行循环；磁盘修改后Agent、窗口、会话与草稿继续保留。
每个Agent启动时读取最新AGENTS及APPEND_SYSTEM，按Agent身份冻结指令，
同一Agent的后续请求继续使用原正文。配置文件修改随应用重启生效。

首次交互启动在基础可信主UI首屏后显示深色三选模态窗：仅本次、记住当前
worktree、保持受限。项目来源获批后才装配；保持受限或关闭确认窗时保留基础UI。
首次装配前后的来源一致性检查继续保留，headless参数沿用原有语义。
项目信任摘要覆盖配置、可执行来源和目录身份；AGENTS、APPEND_SYSTEM及支持
格式的文档变化独立于摘要。详细规则见 `doc/dev/app/CONFIGURATION.org`。

### 改一处代码

1. 先读根 `AGENTS.md` 和目标目录的 `AGENTS.md`，确认职责与边界。
2. 选一个 crate 跑相关测试，例如 `cargo test -p magumu_agent`。
3. 做最小改动，保持字段、错误类型、取消顺序和断言不变。
4. 运行 `make check`，再跑改动范围的真实回归。
5. 用 `jj describe` 写清变更，`jj new` 开始下一项工作。

### 验证分层

- 快速门禁：`make check`，包含行宽报告、rustfmt、严格 Clippy
  和组件内联控制流规则
- 定向测试：`cargo test -p <crate>`，按改动范围选择
- 真实终端：先 `cargo build -p magumu`，再运行
  `python3 packages/app/tests/pty_smoke.py` 等脚本

全量 `cargo test --workspace` 代价很高。日常验收按改动范围选择，
提交前至少运行 `make check`。测试数据优先使用属性测试或临时目录；
固定数据仅在复现真实事故时使用。

构建缓存维护统一遵循`doc/dev/CONTRIBUTING.org`第6节：普通工作区共用根target，
固定编译参数，定向测试显式选择--lib/--test；共享target由主工作区维护者在
使用者退出后统一执行时间戳、保留目标热身、预览、回收及复验。临时测量target
由创建者回收；暂停任务的产物先纳入保留清单，冻结映像及固定宿主须保存在共享
target之外的完整隔离装配中并记录摘要。当前采用人工流程，自动化另行实现。

### 文档地图

- 用户入口：根 `README.org`
- 文档中心：`doc/README.org`，区分用户文档（`doc/user/`）与开发者文档（`doc/dev/`）
- 用户手册：`doc/user/README.org`，面向使用者的入门、配置、按键、工作流与排障指南
- 开发者索引：`doc/dev/README.org`，按阅读深度组织入口与阅读路径
- 系统全景：`doc/dev/overview/ARCHITECTURE.org`、`doc/dev/overview/CONCEPTS.org`、`doc/dev/overview/REPO_MAP.org`
- 开发流程：`doc/dev/CONTRIBUTING.org`、`doc/dev/TESTING.org`、`doc/dev/TROUBLESHOOTING.org`、`doc/dev/RELEASE.org`
- 性能计量：`doc/dev/PERFORMANCE_BASELINE.org`，独立 C17/汇编包 `packages/perf-meter/`、固定内核、单位与 learn 回退合同；项目接入位于 `scripts/performance_baseline.py`。
- 任务指南：`doc/dev/guides/`，覆盖工具、配置字段、Adapter、TUI 界面与协议演进
- 说明文档：`doc/dev/`，保留领域专题路径；各目录 `AGENTS.md` 保留职责与验证入口
- 应用与配置：`packages/app/AGENTS.md`、`doc/dev/app/CONFIGURATION.org`
- 最小执行内核：`packages/agent/AGENTS.md`；Run 控制：`packages/run-controller/AGENTS.md`
- 会话数据与公共客户端：`packages/session-api/src/`；上下文算法：`packages/context/src/`
- 任务规则：`packages/tasks/src/`；协作规则：`packages/collaboration/src/`
- 模型与工具领域：`packages/model/AGENTS.md`、`packages/tools-provider/AGENTS.md`
- 会话协议：`doc/dev/agent/PROTOCOL.org`，源码所有者为 `packages/session-api/`
- TUI 与窗口框架：`packages/tui/AGENTS.md`、`packages/tui/src/framework/AGENTS.md`、`doc/dev/tui/KEYMAP.org`
- 任务图与审查操作：`doc/dev/tui/TASKS.org`
- 组合内核：`packages/core/AGENTS.md`、`packages/compat/README.md`、`doc/dev/compat/COMPONENTS.org`
- 动态模块：`packages/compat-native/AGENTS.md`、`doc/dev/compat-native/WIRE.org`
- 项目知识：`packages/knowledge/AGENTS.md`
- ACP：`packages/acp/AGENTS.md`、`packages/acp-module/AGENTS.md`

# 项目组成
Cargo 工作区的 36 个包与共享测试源码 `test-support/` 统一位于 `packages/`，使用 Rust 2024，resolver 为 3。
完整成员与包名见 `doc/dev/overview/REPO_MAP.org`。

## 执行与领域边界

- `magumu_agent` 只拥有消息、调用、事件、取消、受管 Loop、Facts 和 MemorySession。
- `magumu_session_api` 拥有会话 DTO、Command/Event/Snapshot、公开 Error、协议与受管 Client。
- `magumu_context` 拥有历史投影、物化、恢复、压缩与候选准备算法。
- `magumu_tasks` 拥有任务图、预算、完成、审查和生命周期规则。
- `magumu_collaboration` 拥有成员、路由、可见性、投递和协作任务规则。
- `magumu_run_controller` 拥有 Run 准入、lease/revision、取消、排空及原子提交；私有 Actor 单写状态，提交前复核候选身份与实时授权，checkpoint 后确认。
- `magumu_model` 拥有中立受管模型服务、Provider/Model 设置、凭据和 HTTP 传输；业务身份由外围转换为有界 `AuditLink`，每次尝试经显式准入能力。
- `magumu_tools_provider` 默认提供工具合同；`runtime` feature 提供文件、进程、附件、LSP 与 Lua 运行实现。工具默认规则归该领域声明，实时策略求值归外围。
- `app` 聚合完整 `Config` 并装配唯一附件存储；主题与平台剪贴板归 TUI。各领域设置、默认值、字段说明及 Schema 使用同一声明源。
- 调用经 core/host 受管接口，保持 Scope、代次、授权及清理链。内核依赖方向见 `doc/dev/overview/ARCHITECTURE.org`。
- `session-api` 与三个规则领域保持独立于运行控制实现；TUI 和协议消费者通过 API 访问受管服务。公开 Error/API 视图使用纯数据聚合，Actor 通道和执行器句柄归运行侧私有实现。

## 目录

- `packages/document-reader/`：文档Reader固定拥有型协议与配置声明
- `packages/document-formats/`：可选指令、技能及预设元数据解释器；业务库为rlib，
  `module.rs`为`magumu_document_formats_module`独立cdylib example
- `packages/acp/`：官方SDK稳定v1 stdio双向连接、完整Agent执行后端及受管取消；包名`magumu_acp`，边界见`packages/acp/AGENTS.md`
- `packages/core/`：组合内核；包名 `core`，库名 `composition_core`。修改内核语义前阅读 `packages/core/AGENTS.md`
- `packages/core/examples/`：仅通过公开 API 使用内核的可执行示例，依赖列入 core 的 dev-dependencies
- `packages/compat/`：语言无关的组件定义、本地执行、值和可调用句柄；包名 `composition_compat`
- `packages/host/`：agent与TUI共享的Application组合根、服务装配和调用作用域；包名composition_host
- `packages/compat-macros/`：目标语言无关的ComponentValue派生及
  component_interface对象/客户端生成；包名composition_compat_macros
- `packages/compat-native/`：稳定C ABI动态模块、异步宿主回调、代码租约及安全卸载；
  固定宿主加载未知模块验收见tests/dynamic.rs。旧原生Key<S>通过
  Interfaces::bind_native复用原服务槽，内核能力通过
  compat::Kernel的通用Object提供
- `packages/compat-lua/`：嵌入式 LuaJIT 后端，使用内置源码构建的 mlua，
  不启用 send；包名 `composition_lua`
- `packages/language-lua/`：可独立编译的Lua语言支持cdylib，
  包名composition_language_lua；app和agent正常依赖不链接解释器，
  须通过backend目标显式装配
- `packages/agent/`：最小模型工具循环、事实屏障及独立内存会话；包名 `magumu_agent`
- `packages/session-api/`：稳定会话数据、公开错误、协议与受管客户端；包名 `magumu_session_api`
- `packages/context/`：冻结输入上的上下文算法与候选；包名 `magumu_context`
- `packages/tasks/`：任务图、预算、完成、审查和生命周期规则；包名 `magumu_tasks`
- `packages/collaboration/`：成员、路由、投递和可见性规则；包名 `magumu_collaboration`
- `packages/run-controller/`：Run 生命周期、运行私有句柄、事实与候选原子提交；包名 `magumu_run_controller`
- `packages/model/`：中立模型服务、配置目录、凭据与 HTTP 传输；包名 `magumu_model`
- `packages/tools-provider/`：默认工具合同与可选 runtime 实现；包名 `magumu_tools_provider`
- `packages/mcp/`：官方SDK协议边缘、受管服务器会话、工具目录与显式
  资源/prompt选择；包名`magumu_mcp`，工具接入外围受管目录，
  在原Application中运行；业务库为rlib，`module.rs`为
  `magumu_mcp_module`独立cdylib example
- `packages/vcs-provider/`：Git/Jujutsu进程后端；包名`magumu_vcs_provider`，
  业务库为rlib，`module.rs`为`magumu_vcs_module`独立cdylib example
- `packages/dual-components/`：Echo/Greeter共享双部署示例；包名
  `composition_dual_components`，业务库为rlib，`module.rs`为
  `composition_dual_components_module`独立cdylib example
- `packages/knowledge/`：独立SQLite项目事实、note、primer、实时授权检索和
  默认关闭的维护任务；包名`magumu_knowledge`，不修改业务Snapshot；
  约束见packages/knowledge/AGENTS.md
- `packages/tui/`：Ratatui/Crossterm 全屏调度客户端及独立 Buffer/Window/Tab
  框架；包名 `magumu_tui`。框架契约见 packages/tui/src/framework/AGENTS.md，
  业务适配见 packages/tui/src/workspace/AGENTS.md
- `packages/diagram-protocol/`：Mermaid 协议与布局 DTO；包名 `magumu_diagram_protocol`
- `packages/diagram-worker/`：独立 Mermaid 布局与平台隔离；包名`magumu_diagram_worker`，二进制
  `magumu-diagram-worker`，与app邻接安装
- `packages/app/`：`magumu` 可执行程序、严格配置、示例和真实 PTY 回归测试
- 根 `Cargo.toml`：成员列表、共享包元数据和依赖版本
- 根 `Cargo.lock`：唯一纳入版本管理的依赖锁文件
- 根 `target/`：共享构建产物，由 Git 忽略

在仓库根目录运行：

```sh
cargo run -p core --example example
cargo run -p core --example lua
cargo run -p magumu -- --memory
cargo test --workspace
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo build -p magumu -p magumu_diagram_worker --bins
cargo build -p magumu_mcp --example magumu_mcp_module
cargo build -p magumu_vcs_provider --example magumu_vcs_module
cargo build -p magumu_document_formats --example magumu_document_formats_module
cargo build -p composition_dual_components --example composition_dual_components_module

python3 packages/app/tests/pty_smoke.py
python3 packages/app/tests/pty_approval.py
python3 packages/app/tests/pty_windows.py
ast-grep test
ast-grep scan \
  --filter '^rust-component-inline-control-flow$' \
  --report-style short
```

四个example独立导出C ABI入口，业务rlib供Rust消费者链接；
`composition_native`列为这些包的dev-dependency。开发产物位于共享
`target/debug/examples/`，`--profile release`对应`target/release/examples/`。
官方发行由`packages/app/distribution.json`的format 2及`build_targets`选择真实目标，
模块仍安装到`modules/`，`release-manifest.json`保持format 1。
固定宿主fixture保持独立临时cdylib，在宿主固定后单独编译。

注意，全量运行测试代价**极其昂贵**，验收只需要运行关心的测试以及lint即可

AST结构规则位于rules/，正反例与诊断快照位于rule-tests/，配置入口
sgconfig.yml。默认warning扫描组件工厂/回调的大型内联分派和深层闭包；
显式--error可作失败门禁，不能用自动fix改资源清理。规则边界见
rules/README.md

不要引入成员级锁文件；可执行示例统一位于 packages/core/examples。根 README 面向
使用者；目录约束写入对应 AGENTS.md；示例不得依赖内核私有模块

源码和测试都必须正常分行。tracing!/select!/json!等宏内部不能因
rustfmt未展开而保留整段单行：日志每个字段独立，select每个分支展开，
配置结构逐字段，测试按准备/触发/断言/回收组织。组件工厂只装配、
克隆并转交具名实现；注册、方法分派、清理和复杂投影不能藏在嵌套
闭包中。保持原字段、错误类型、取消顺序和断言，不能靠删逻辑或缩弱
测试提升可读性

开发和测试配置使用`debug = 0`及`incremental = true`，复用根`target/`
中的crate内增量结果。关注缓存增长与磁盘余量；专用测量夹具可显式关闭增量。

用户文档及角色提示词文档统一使用中文，保留代码标识符、命令、配置字段名和必要的协议原文。文档应描述当前实现，不保存过程汇报

应用与独立Keymap配置使用无版本JSONC，支持行块注释和尾随逗号，严格拒绝
重复键、未知字段、非法null、根version及Provider.adapter_version。
统一文本边界位于composition_config::ParsedDocument；机器发布物/HTTP/ABI的
JSON保持严格。标准config和keys均支持.jsonc/.json唯一候选，双文件报歧义。
Provider按实际发布的Adapter名称唯一解析major，同名多major明确报歧义；
组件目标、机器发布物、ABI与contract保留协议版本。providers定义连接策略和
Model预算；样例与测试同步迁移。模型测试只用本地回环服务器及隔离临时凭据。
凭据支持环境引用、用户直接值和可信argv来源；运行期获取值仅驻留有界内存。
日志默认位于项目之外的用户状态目录。

项目来源装配前经三选择信任审查，记忆批准绑定worktree身份及来源摘要；
变化或撤销沿正常关闭链退出后重审。scripts/dev-run按发行清单和共享target
选择临时装配组件，--all仅装配发行扩展，具体远程服务继续按配置启用。
交互、角色和工具不变量见doc/dev/app/WORKFLOW.org、doc/dev/app/CONFIGURATION.org、
packages/run-controller/AGENTS.md及packages/tui/AGENTS.md；协议版本以源码宏与对应PROTOCOL文档为准。

agent的目的是为了让agent一直跑下去
