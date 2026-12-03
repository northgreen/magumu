# 文档索引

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

**新贡献者**：根 README → [ARCHITECTURE](overview/ARCHITECTURE.md) →
[REPO_MAP](overview/REPO_MAP.md) → [CONTRIBUTING](CONTRIBUTING.md) →
目标 crate 的 `README.md` 与 `AGENTS.md`。

**扩展者**：ARCHITECTURE 的“扩展点”一节 → [guides/](guides/) 中对应任务 →
[doc/compat/COMPONENTS.md](compat/COMPONENTS.md)、[doc/app/PROVIDERS.md](app/PROVIDERS.md)
等深度文档。

**内核维护者**：REPO_MAP → [core/AGENTS.md](../core/AGENTS.md) →
[doc/compat/PORTABLE.md](compat/PORTABLE.md) → [doc/compat-native/WIRE.md](compat-native/WIRE.md)
→ 协议文档。

## 总览

- [ARCHITECTURE.md](overview/ARCHITECTURE.md)：分层、进程模型、一次请求的生命周期、
  状态与信任边界、扩展点。
- [CONCEPTS.md](overview/CONCEPTS.md)：组件、作用域、代次、任务、上下文等术语。
- [REPO_MAP.md](overview/REPO_MAP.md)：34 个工作区成员的职责、入口、文档和验证命令。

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
| agent | [doc/agent/](agent/) | 上下文、权限、协议、任务、VCS、能力组、网络审计 |
| TUI | [doc/tui/](tui/) | 按键、场景、文档页、主题、协议、补全、Mermaid |
| 组件 | [doc/compat/](compat/) | 组件声明与装配、Rust 双部署、可移植值 |
| 原生模块 | [doc/compat-native/WIRE.md](compat-native/WIRE.md) | C ABI、消息格式与生命周期 |
| MCP | [doc/mcp/OAUTH.md](mcp/OAUTH.md) | MCP OAuth 配置与授权 |
| 应用内开放能力 | [doc/app/components/OPENNESS.md](app/components/OPENNESS.md) | 可信扩展与状态连续性 |

各 crate 的一行职责与文档对应关系见 [REPO_MAP.md](overview/REPO_MAP.md)。
各目录的 `AGENTS.md` 保留职责边界、验证入口和实现约束，面向修改该目录的读者。

## 写作约定

- 说明文档放在 `doc/`，按 crate 分目录；各目录的 `AGENTS.md` 留在原位置。
- 用户文档使用中文，保留代码标识符、命令、配置字段名和协议原文。
- 每篇文档开头说明读者、前置知识和读完能做什么，正文由浅入深。
- 结论优先引用源码、测试或协议文档；新增事实时同步更新对应深度文档。
- 新增或移动文档时，更新本索引和根 `AGENTS.md` 的“文档地图”。
- `dist/reference/` 与 `dist/schema/` 由 `magumu config docs|schema` 生成，手改会在下次导出时丢失。

