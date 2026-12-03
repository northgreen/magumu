# 贡献指南

## 1. 环境

- Rust 1.90 或更新版本
- C 编译工具链（内置 LuaJIT 需要）
- Python 3（真实 PTY 需要 pyte；打包与安装验收使用标准库）
- `jj`（仓库使用 Jujutsu；Git 工作流同样可用）

首次构建：

```sh
cargo build -p magumu -p magumu_diagram_worker --bins
cargo run -p example
cargo run -p example --bin lua
```

## 2. 工作流

1. 开始前读根 `AGENTS.md` 和目标目录的 `AGENTS.md`。
2. 用 `jj describe` 写清本次改动；工作区保持线性历史，同步子工作区优先变基或合并。
3. 做最小改动，保留既有字段、错误类型、取消顺序和断言。
4. 运行 `make check`，再按改动范围运行定向测试和真实终端回归。
5. 请用户确认实现；确认后更新 `describe`，再 `jj new` 开始下一项。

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


## 7. 提交前清单

- [ ] 用户已确认改动符合预期
- [ ] `make check` 通过
- [ ] 改动范围内的定向测试通过
- [ ] 涉及 TUI、打包或模块时，对应 PTY/打包脚本通过
- [ ] 新增字段、协议或行为已同步文档与示例
- [ ] `jj describe` 准确描述改动
- [ ] 没有遗留调试代码、临时文件或临时工作区
