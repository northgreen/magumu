# 文档索引

面向使用者、贡献者与组件扩展者。架构基准：2026-12-03。
专题文档保留当前路径；源码按领域所有者定位。

## 阅读深度

| 层级 | 回答的问题 | 入口 |
|---|---|---|
| L0 入门 | 项目是什么，怎么跑起来，第一处改动在哪里 | [README.org](../README.org) |
| L1 全景 | 系统由哪些部分组成，一次请求怎样流动 | [overview/ARCHITECTURE.md](overview/ARCHITECTURE.md) |
| L1 概念 | 文档里的术语各自指什么 | [overview/CONCEPTS.md](overview/CONCEPTS.md) |
| L1 仓库 | 每个目录负责什么，改动会碰到谁 | [overview/REPO_MAP.md](overview/REPO_MAP.md) |
| L2 开发 | 怎样验证、排错、提交 | [CONTRIBUTING.md](CONTRIBUTING.md)、[TESTING.md](TESTING.md)、[TROUBLESHOOTING.md](TROUBLESHOOTING.md) |
| L3 任务 | 新增工具、Adapter、配置字段、TUI 界面、协议版本 | [guides/](guides/) |
| L3 发布 | 打包、校验、安装 | [RELEASE.md](RELEASE.md) |
| L4 模块 | 某个子系统的完整契约与不变量 | 下方“模块文档” |

## 四条阅读路径

**使用者**：根 README → [交互工作流](app/WORKFLOW.md) → [配置指南](app/CONFIGURATION.md)
→ 按需阅读 [Provider](app/PROVIDERS.md)、[Skills](app/SKILLS.md)、[MCP](app/MCP.md)。
任务创建、分配、审查和影子拆分见[任务图与审查](tui/TASKS.md)。

**新贡献者**：根 README → [ARCHITECTURE](overview/ARCHITECTURE.md) →
[REPO_MAP](overview/REPO_MAP.md) → [CONTRIBUTING](CONTRIBUTING.md) →
目标 crate 的 `README.md` 与 `AGENTS.md`。

**扩展者**：ARCHITECTURE 的“改动入口”一节 → [guides/](guides/) 中对应任务 →
[doc/compat/COMPONENTS.md](compat/COMPONENTS.md)、[doc/app/PROVIDERS.md](app/PROVIDERS.md)
等深度文档。

**内核维护者**：REPO_MAP → [core/AGENTS.md](../core/AGENTS.md) →
[doc/compat/PORTABLE.md](compat/PORTABLE.md) → [doc/compat-native/WIRE.md](compat-native/WIRE.md)
→ 协议文档。

## 总览

- [ARCHITECTURE.md](overview/ARCHITECTURE.md)：分层、进程模型、一次请求的生命周期、
  状态与调用边界、改动入口。
- [CONCEPTS.md](overview/CONCEPTS.md)：组件、作用域、代次、任务、上下文等术语。
- [REPO_MAP.md](overview/REPO_MAP.md)：33 个工作区成员的职责、入口、文档和验证命令。

## 源码所有者与验证入口

| 领域 | 当前入口 | 基本命令 |
|---|---|---|
| 最小循环、事实与内存会话 | [agent/AGENTS.md](../agent/AGENTS.md) | `cargo test -p magumu_agent`；`cargo run -p magumu_agent --example memory` |
| 任务、角色、权限、上下文、历史与 Actor | [orchestration/AGENTS.md](../orchestration/AGENTS.md) | `cargo test -p magumu_orchestration --test task_publication --test task_execution` |
| 业务 wire 与应用模型桥 | `orchestration/src/protocol/`、`orchestration/src/model_bridge/` | `cargo test -p magumu_orchestration --test typed_protocol --test page_wire` |
| 中立模型、Provider 设置与 HTTP | [model/AGENTS.md](../model/AGENTS.md) | `cargo test -p magumu_model` |
| 工具合同与运行实现 | [tools-provider/AGENTS.md](../tools-provider/AGENTS.md) | `cargo check -p magumu_tools_provider --lib --no-default-features`；`cargo test -p magumu_tools_provider --features runtime` |
| 完整 Config、Schema 聚合与来源 | `app/src/configuration/`、`app/src/sources/` | `cargo run -p magumu -- config check --config app/config.example.json` |
| 主题、平台剪贴板与窗口 | `tui/src/configuration/`、`tui/src/clipboard.rs`、`tui/src/framework/` | `cargo test -p magumu_tui` |

领域 Settings 是字段、默认值与 Schema 的唯一声明源，app 负责聚合。
工具默认 Rule 数据归 tools-provider，实时策略求值归 orchestration。
`doc/agent/` 中的权限、任务、上下文和历史协议由 orchestration 实现；
公开 `agent.*` 协议身份沿用已有合同。

模型/工具桥接和 Config 最终接线的 TODO 见
[ARCHITECTURE.md](overview/ARCHITECTURE.md)。新增扩展按上述所有者落位。

## 开发与发布

- [CONTRIBUTING.md](CONTRIBUTING.md)：环境、工作流、改动类型对照表、文档规范。
- [TESTING.md](TESTING.md)：测试分层、命令选择、真实终端与打包验收。
- [TROUBLESHOOTING.md](TROUBLESHOOTING.md)：按症状查找配置、模型、来源、组件和终端问题。
- [RELEASE.md](RELEASE.md)：发行清单、打包、校验、安装与卸载。

## 任务指南

- [guides/ADD_TOOL.md](guides/ADD_TOOL.md)：新增内置工具或动态工具。
- [guides/ADD_CONFIG_FIELD.md](guides/ADD_CONFIG_FIELD.md)：新增严格配置字段与 Schema 文档。
- [guides/ADD_PROVIDER_ADAPTER.md](guides/ADD_PROVIDER_ADAPTER.md)：新增 API type、Adapter 与 Provider。
- [guides/ADD_TUI_SURFACE.md](guides/ADD_TUI_SURFACE.md)：新增斜杠命令、Action、Buffer 内容或展示器。
- [guides/EVOLVE_PROTOCOL.md](guides/EVOLVE_PROTOCOL.md)：演进 wire DTO、组件接口与 ABI。

## 模块文档

| 目录 | 入口 | 内容 |
|---|---|---|
| 应用 | [doc/app/](app/) | 配置、工作流、Provider、模型、MCP、ACP、Skills、工具、资源 |
| 执行与编排专题 | [doc/agent/](agent/) | 上下文、权限、业务协议、任务、VCS、能力组；实现归 orchestration，模型审计归 model |
| TUI | [doc/tui/](tui/) | 按键、场景、文档页、主题、协议、补全、任务图、Mermaid |
| 组件 | [doc/compat/](compat/) | 组件声明与装配、Rust 双部署、可移植值 |
| 原生模块 | [doc/compat-native/WIRE.md](compat-native/WIRE.md) | C ABI、消息格式与生命周期 |
| MCP | [doc/mcp/OAUTH.md](mcp/OAUTH.md) | MCP OAuth 配置与授权 |
| 应用内开放能力 | [doc/app/components/OPENNESS.md](app/components/OPENNESS.md) | 可信扩展与状态连续性 |

各 crate 的一行职责与文档对应关系见 [REPO_MAP.md](overview/REPO_MAP.md)。
各目录的 `AGENTS.md` 保留职责边界、验证入口和实现约束，面向修改该目录的读者。

## 专题导航中的路径约定

| 专题 | 源码位置 |
|---|---|
| 工具扩展 | `tools-provider/src/` 的合同与 runtime，`orchestration/src/` 的策略适配 |
| Adapter 扩展 | `model/src/` 的中立实现，`orchestration/src/components/adapter.rs` 的应用接口 |
| 配置字段 | 对应领域 Settings，`app/src/configuration/` 聚合及 Catalog |
| 业务协议演进 | `orchestration/src/protocol/` |
| 内置提示词 | `orchestration/prompts/` |
| 原生 MCP/VCS/文档格式/双部署入口 | 对应业务包 `module.rs`，作为 cdylib example 构建 |

TODO：`guides/`、`CONTRIBUTING.md`、`TESTING.md` 及模型、权限、审计专题中的
源码示例与定向测试命令须按最终源码冻结逐项复核；定位以本页和仓库地图为入口。

## 写作约定

- 说明文档放在 `doc/` 的领域专题目录；源码所有者按仓库地图定位，各目录的 `AGENTS.md` 留在原位置。
- 用户文档使用中文，保留代码标识符、命令、配置字段名和协议原文。
- 每篇文档开头说明读者、前置知识和读完能做什么，正文由浅入深。
- 结论优先引用源码、测试或协议文档；新增事实时同步更新对应深度文档。
- 新增或移动文档时，更新本索引和根 `AGENTS.md` 的“文档地图”。
- `dist/reference/` 与 `dist/schema/` 由 `magumu config docs|schema` 生成，手改会在下次导出时丢失。
