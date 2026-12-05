# 贡献指南

## 1. 环境

- Rust 1.90 或更新版本
- C 编译工具链（内置 LuaJIT 需要）
- Python 3（真实 PTY 需要 pyte；打包与安装验收使用标准库）
- `jj`（仓库使用 Jujutsu；Git 工作流同样可用）

首次构建：

```sh
cargo build -p magumu -p magumu_diagram_worker --bins
cargo run -p core --example example
cargo run -p core --example lua
```

## 2. 工作流

1. 开始前读根 `AGENTS.md` 和目标目录的 `AGENTS.md`。
2. 用 `jj describe` 写清本次改动；工作区保持线性历史，同步子工作区优先变基或合并。
3. 做最小改动，保留既有字段、错误类型、取消顺序和断言。
4. 运行 `make check`，再按改动范围运行定向测试和真实终端回归。
5. 请用户确认实现；确认后更新 `describe`，再 `jj new` 开始下一项。

任务收尾同时检查构建缓存和临时产物，按第 6 节决定本轮回收范围。

提交信息使用约定式提交，例如 `feat(agent): 增加工具预算字段`、
`docs(tui): 补充命令扩展说明`。

## 3. 验证分层

| 层级 | 命令 | 用途 |
|---|---|---|
| 快速门禁 | `make check` | 行宽报告、rustfmt、严格 Clippy、ast-grep 规则 |
| 定向测试 | `cargo test -p <包名>` | 改动 crate 的单元与集成测试 |
| 属性测试 | 随 crate 测试运行 | 解析、合并、序列化等不变量 |
| 真实终端 | `python3 app/tests/pty_*.py` | TUI、按键、审批、组件与打包行为 |
| 打包安装 | `app/tests/local_install.py`、`packaged_*.sh` | 发行清单、安装器与邻接模块 |

全量 `cargo test --workspace` 代价很高。日常按改动范围选择，提交前至少运行
`make check`。测试类型与脚本选择见 [TESTING.md](TESTING.md)。

## 4. 改动类型对照表

| 改动 | 先看 | 同步更新 | 验证 |
|---|---|---|---|
| 配置字段 | 各领域 `Settings`；外围策略为 `orchestration/src/config/declarations.rs`，模型为 `model/src/settings/` | `app/src/configuration/application.rs`、`catalog.rs`、示例配置、`doc/app/CONFIGURATION.md` | 所属领域测试、`cargo test -p magumu`、`config check`、`config schema/docs` |
| 工具 | `tools-provider/src/spec.rs`、`src/runtime/`；外围策略适配为 `orchestration/src/tools.rs` | `doc/app/TOOLS.md`、角色白名单示例、权限规则 | `cargo test -p magumu_tools_provider --features runtime`、`cargo test -p magumu_orchestration --test component_tools`，涉及界面时加 PTY |
| Adapter / API type | `orchestration/src/components/adapter.rs`；中立模型服务为 `model/src/service.rs` | `doc/app/PROVIDERS.md`、Adapter 清单示例 | `cargo test -p magumu_model`、`cargo test -p magumu_orchestration --test providers --test adapter_lua` |
| 业务 wire DTO | `orchestration/src/protocol/` | `doc/agent/PROTOCOL.md`、`orchestration/AGENTS.md` | `cargo test -p magumu_orchestration --test typed_protocol --test page_wire` |
| 最小循环与事实 | `agent/src/engine.rs`、`src/facts.rs`、`src/interfaces.rs` | `agent/AGENTS.md`、外围内核适配 | `cargo test -p magumu_agent` |
| 组件接口 | `compat/src/contract.rs`、`compat-macros/` | `doc/compat/COMPONENTS.md`、`doc/compat/PORTABLE.md` | `cargo test -p composition_compat`、双部署测试 |
| 原生 ABI | `compat-native/src/` | `doc/compat-native/WIRE.md`、模块清单 | `cargo test -p composition_native`、`pty_components.py` |
| TUI 命令或 Action | `tui/src/components/command_registry.rs`、`tui/src/actions.rs` | `doc/tui/COMPLETION.md`、`doc/tui/KEYMAP.md` | `cargo test -p magumu_tui`、`pty_keymap.py` |
| TUI 窗口或内容 | `tui/src/framework/`、`tui/src/workspace/` | `doc/tui/SCENE.md`、`doc/tui/DOCUMENT.md` | `cargo test -p magumu_tui`、对应 PTY |
| 动态模块 | 业务包 lib 或同包 `module.rs` example、`app/distribution.json` 的 `build_targets` | 模块清单、`doc/app/components/OPENNESS.md` | `pty_components.py`、打包验收 |
| 文档格式 | `document-reader/`、`document-formats/` | `document-formats/README.md`、`app/distribution.json` | `document_formats_cli.py`、`pty_document_formats.py` |
| 知识库 | `knowledge/`、`orchestration/src/knowledge/` | `doc/app/KNOWLEDGE.md` | `cargo test -p magumu_knowledge`、`pty_knowledge.py` |
| 文档 | `doc/README.md` 与根 `AGENTS.md` 文档地图 | 相关深度文档、索引、链接 | 链接检查、`make check` |

新增配置字段时，字段说明、默认值、示例和 Schema 来自同一份类型声明。
手改 `dist/reference/` 或 `dist/schema/` 会在下次导出时丢失。

## 5. 文档规范

- 说明文档放在 `doc/` 的领域专题目录；`doc/agent/` 保留现有路径，源码所有者按仓库地图定位，各目录的 `AGENTS.md` 留在原位置。
- 用户文档和角色提示词使用中文，保留代码标识符、命令、配置字段名和协议原文。
- 每篇开头说明读者、前置知识和读完后能做什么；介绍性文档由浅入深。
- 描述当前实现，保留结论背后的源码、测试或协议依据。
- 避免自设误解式转折（先否定一个上文未出现的说法，再给出正面结论）。
- 避免同一句里堆叠并列否定；需要合并时使用“或”“以及”组织成否定并列句。
- 新增或移动文档后，更新 [文档索引](README.md) 和根 `AGENTS.md` 的“文档地图”。


## 6. 构建缓存与产物回收

本节供日常开发和多工作区协调使用，目标是复用常用构建，同时回收历史测试程序、
依赖变体和临时夹具产物。流程采用手动维护批次；当前仓库尚未提供自动回收脚本。

### 日常构建

- 同一任务固定工具链、profile、features、target 和 `RUSTFLAGS`，采用根
  `Cargo.toml` 的 dev/test 配置：`debug = 0`、`incremental = true`。
- 普通构建使用根 `target/`；独立 Jujutsu 工作区显式指向同一个绝对
  `CARGO_TARGET_DIR`。Cargo 的构建锁继续协调构建进程。
- 按改动范围运行定向测试；`cargo test -p 包名 过滤词` 仍可能构建该包的多个测试
  目标，需要缩小构建范围时使用 `--lib` 或 `--test 目标名`。
- 特殊编译参数、固定宿主夹具及隔离测量使用项目外的专用临时 target，创建者记录
  目录和所有者，在进程退出、动态库释放后回收。需要验收的产物留到验收结束。
- 任务结束检查 `deps`、`incremental`、examples、交叉编译目录及成员内残留
  `target`。根据当前用途处理，跨平台验证缓存也纳入保留清单。

### 维护前协调

由主工作区的一名维护者负责共享 target 的回收；子 agent 只报告占用及自己创建的
临时目录。每次任务收尾检查占用；发生编译配置切换、集中验收或明显增长后，安排
一次维护批次。容量预警阈值由使用者按磁盘余量设置。

1. 记录目标目录、当前占用、待恢复任务和正在运行的构建、测试及应用进程。
2. 与所有共享该目录的工作区约定暂停新增构建，等待现有使用者退出；暂停中的任务
   先保存源码和恢复信息，将其仍需使用的产物列入保留清单。
3. 汇总本轮要保留的应用、测试目标、模块、profile、features 和平台组合。暂时用到
   的旧映像或固定宿主夹具由其所有者确认保留或回收。
   仍需验收的冻结产物先保存到共享 target 之外的隔离目录，保留完整装配、邻接模块、
   资源及摘要；保留清单本身无法保护时间戳之前的旧映像。
4. 确认热身构建所需磁盘余量。余量不足时先处理已确认可回收的临时产物，再开始
   热身；执行中遇到构建失败或空间不足，停止本轮回收并保留现场。

Cargo 的构建锁只覆盖其自身操作，维护者仍须负责整个维护期间的工作区协调。

### 时间戳回收批次

先安装 `cargo-sweep` 并通过 `cargo sweep --help` 核对 `--stamp`、`--file` 和
`--dry-run`。工具安装独立进行，避免在空间紧张时临时编译安装工具。
以下命令在主工作区根目录、统一的 `CARGO_TARGET_DIR` 下执行：

```sh
cargo sweep --stamp

# 按保留清单热身；这里给出应用和 TUI 单元测试的示例
cargo build -p magumu -p magumu_diagram_worker --bins
cargo test -p magumu_tui --lib --no-run

cargo sweep --dry-run --file
```

其他保留目标也须在时间戳之后完成对应的构建或测试编译，覆盖仍需使用的工作区和
参数组合。`--no-run` 用于保留测试产物，行为验收继续按本次任务的测试清单执行。

维护者检查预览的目录和候选产物，确认范围后执行：

```sh
cargo sweep --file
```

仅按日期清理适合回收长期闲置产物；同一天产生的大量历史变体采用上述时间戳批次。
文件名前缀相同的程序可能对应多个有效配置，清理以工具识别的 Cargo 产物组为单位。
Cargo 自身的下载缓存回收另行管理，项目 `target` 按本节维护。

### 回收后验收与收口

1. 再执行保留清单中的常用构建和测试编译，确认成功，并观察是否发生预期之外的
   大范围重建；涉及运行中应用的产物再做对应启动检查。
2. 核对回收前后占用及磁盘余量。检查成员内独立 target、专用临时目录和测量映像，
   由创建者回收已完成用途的产物；源码、测试输入及用户数据按各自用途保留。
3. 按工具输出核对本轮时间戳文件的位置，回收已完成维护的临时标记，再恢复其他
   工作区构建。维护中断后重新开始时间戳批次。
4. `cargo clean` 作为明确接受重编译成本时的人工操作；执行前先预览和确认范围。
   日常收尾沿用选择性回收流程。

本流程于 2026-12-05 核对
[cargo-sweep v0.8.0 官方说明](https://github.com/holmgr/cargo-sweep/blob/v0.8.0/README.md)，
采用已发布的时间戳和预览选项；安装其他版本时以该版本帮助输出复核命令。

## 7. 提交前清单

- [ ] 用户已确认改动符合预期
- [ ] `make check` 通过
- [ ] 改动范围内的定向测试通过
- [ ] 涉及 TUI、打包或模块时，对应 PTY/打包脚本通过
- [ ] 新增字段、协议或行为已同步文档与示例
- [ ] `jj describe` 准确描述改动
- [ ] 没有遗留调试代码、临时文件或临时工作区
- [ ] 已检查构建缓存；共享 target 回收由维护者统一协调，保留目标通过回收后复验
