# 仓库地图

读者：需要定位代码、判断改动影响面或寻找验证入口的人。
本表覆盖 `Cargo.toml` 的全部 34 个成员；非成员目录列在文末。

## 怎么用

1. 先按职责找到目录，再读该目录的 `README.md` 与 `AGENTS.md`。
2. 需要跨目录改动时，看文末的“依赖方向”和“改动影响面”。
3. 验证命令以 `cargo test -p <包名>` 为起点；真实终端与打包验收见 [TESTING.md](../TESTING.md)。

## 内核与宿主

| 目录 | 包名 | 职责 | 关键入口 | 文档 | 主要验证 |
|---|---|---|---|---|---|
| `core/` | `core` | 组合内核：组件、激活、作用域、Effect/Undo、代次与清理 | `src/runtime/`、`src/context.rs` | [README](../../core/README.md)、[AGENTS](../../core/AGENTS.md) | `cargo test -p core` |
| `config/` | `composition_config` | 严格 JSONC 文档、Schema、合并、配置绑定 | `src/document.rs`、`src/schema.rs` | [README](../../config/README.md) | `cargo test -p composition_config` |
| `compat/` | `composition_compat` | 语言无关的接口、值、对象、可调用句柄与本地执行器 | `src/contract.rs`、`src/executor.rs` | [README](../../compat/README.md)、[组件指南](../compat/COMPONENTS.md) | `cargo test -p composition_compat` |
| `compat-macros/` | `composition_compat_macros` | `ComponentValue`、`component_interface`、portable 装配派生宏 | `src/lib.rs`、`src/interface/` | [README](../../compat-macros/README.md) | `cargo test -p composition_compat_macros` |
| `host/` | `composition_host` | `Application` 组合根、服务装配、Scope、配置与所有权权威 | `src/lib.rs`、`src/assembly.rs` | [README](../../host/README.md) | `cargo test -p composition_host` |
| `compat-native/` | `composition_native` | 稳定 C ABI、MessagePack、代码租约、加载器与 SDK | `src/loader.rs`、`src/abi.rs` | [README](../../compat-native/README.md)、[WIRE](../compat-native/WIRE.md) | `cargo test -p composition_native` |
| `compat-lua/` | `composition_lua` | 嵌入式 LuaJIT 后端，内置 mlua，线程绑定执行 | `src/lib.rs` | [README](../../compat-lua/README.md) | `cargo test -p composition_lua` |
| `language-lua/` | `composition_language_lua` | 可独立发行的 Lua 语言后端 cdylib | `src/lib.rs` | [README](../../language-lua/README.md) | `cargo test -p composition_language_lua` |

## 业务运行时

| 目录 | 包名 | 职责 | 关键入口 | 文档 | 主要验证 |
|---|---|---|---|---|---|
| `agent/` | `magumu_agent` | 角色、任务、Run、Worker、上下文、模型、工具、权限、Journal | `src/coordinator.rs`、`src/runner/` | [README](../../agent/README.md)、[AGENTS](../../agent/AGENTS.md) | `cargo test -p magumu_agent` |
| `knowledge/` | `magumu_knowledge` | SQLite 项目事实、note、primer、检索与默认关闭的维护任务 | `src/store.rs`、`src/component.rs` | [README](../../knowledge/README.md) | `cargo test -p magumu_knowledge` |
| `vcs-provider/` | `magumu_vcs_provider` | Git/Jujutsu 工作区、状态、身份与受管写操作 | `src/lib.rs`、`src/status.rs` | [VCS 指南](../agent/VCS.md)、[AGENTS](../../vcs-provider/AGENTS.md) | `cargo test -p magumu_vcs_provider` |
| `i18n/` | `magumu_i18n` | Fluent 目录、界面语言设置与消息解析 | `src/catalog.rs` | [本地化](../app/LOCALIZATION.md)、[AGENTS](../../i18n/AGENTS.md) | `cargo test -p magumu_i18n` |

## 协议与集成

| 目录 | 包名 | 职责 | 关键入口 | 文档 | 主要验证 |
|---|---|---|---|---|---|
| `mcp/` | `magumu_mcp` | MCP 会话、远端服务器、工具目录、OAuth 与审计边缘 | `src/remote.rs`、`src/external.rs` | [MCP 指南](../app/MCP.md)、[AGENTS](../../mcp/AGENTS.md) | `cargo test -p magumu_mcp` |
| `mcp-protocol/` | `magumu_mcp_protocol` | MCP 声明、身份、设置、OAuth 与服务的纯 DTO | `src/lib.rs` | [MCP 指南](../app/MCP.md) | `cargo test -p magumu_mcp_protocol` |
| `mcp-module/` | `magumu_mcp_module` | MCP 的薄 cdylib 入口 | `src/lib.rs` | [AGENTS](../../mcp-module/AGENTS.md) | 父 crate + `pty_mcp.py` |
| `acp/` | `magumu_acp` | ACP v1 stdio 连接、完整外部 Agent 后端与取消 | `src/backend.rs`、`src/stdio.rs` | [ACP 指南](../app/ACP.md)、[AGENTS](../../acp/AGENTS.md) | `cargo test -p magumu_acp`、`pty_acp.py` |
| `acp-protocol/` | `magumu_acp_protocol` | ACP 协议 DTO 与身份 | `src/lib.rs` | [ACP 指南](../app/ACP.md) | `cargo test -p magumu_acp_protocol` |
| `acp-module/` | `magumu_acp_module` | 官方 SDK 桥接与 ACP 模块 cdylib | `src/lib.rs`、`src/bridge.rs` | [AGENTS](../../acp-module/AGENTS.md) | 父 crate + `pty_acp.py` |

## 文档、语法与呈现

| 目录 | 包名 | 职责 | 关键入口 | 文档 | 主要验证 |
|---|---|---|---|---|---|
| `document-reader/` | `magumu_document_reader` | 指令、技能、预设的 Reader 协议与 `documents` 设置 | `src/lib.rs` | [格式指南](../../document-formats/README.md) | `cargo test -p magumu_document_reader` |
| `document-formats/` | `magumu_document_formats` | 可选格式解释器：textile、rdoc、creole、rst、asciidoc、pod 等 | `src/lib.rs` | [README](../../document-formats/README.md) | `cargo test -p magumu_document_formats` |
| `document-formats-module/` | `magumu_document_formats_module` | 文档格式组件的薄 cdylib 入口 | `src/lib.rs` | 父 crate 文档 | `document_formats_cli.py`、`pty_document_formats.py` |
| `syntax-engine/` | `magumu_syntax_engine` | tree-sitter 语法高亮与代码页投影 | `src/highlight.rs` | [AGENTS](../../syntax-engine/AGENTS.md) | `cargo test -p magumu_syntax_engine` |
| `syntax-module/` | `magumu_syntax_module` | 语法引擎的薄 cdylib 入口 | `src/lib.rs` | 父 crate 文档 | `pty_components.py` |
| `tool-presenter/` | `magumu_tool_presenter` | 工具结果页、文本/高亮投影与有界分页 | `src/lib.rs`、`src/page_tests.rs` | [展示器](../tui/TOOL_PRESENTERS.md) | `cargo test -p magumu_tool_presenter` |
| `tool-presenter-module/` | `magumu_tool_presenter_module` | 展示器的薄 cdylib 入口 | `src/lib.rs` | 父 crate 文档 | `pty_presentation.py` |
| `theme-module/` | `magumu_theme_module` | 官方主题组件与旧主题迁移 | `src/lib.rs` | [主题](../tui/THEMES.md) | `cargo test -p magumu_theme_module`、`pty_official_themes.py` |

## 界面与发行

| 目录 | 包名 | 职责 | 关键入口 | 文档 | 主要验证 |
|---|---|---|---|---|---|
| `tui/` | `magumu_tui` | Ratatui 客户端、Buffer/Window/Tab 框架、按键与渲染 | `src/lib.rs`、`src/framework/` | [README](../../tui/README.md)、[AGENTS](../../tui/AGENTS.md) | `cargo test -p magumu_tui`、`pty_keymap.py` |
| `app/` | `magumu` | 可执行程序、CLI、配置目录、来源信任、日志与最终装配 | `src/main.rs`、`src/configuration/` | [README](../../app/README.md)、[AGENTS](../../app/AGENTS.md) | `cargo test -p magumu`、PTY 脚本 |
| `diagram-protocol/` | `magumu_diagram_protocol` | Mermaid 协议、布局数据与平台相关的纯数据类型 | `src/lib.rs` | [Mermaid](../tui/MERMAID.md) | `cargo test -p magumu_diagram_protocol` |
| `diagram-worker/` | `magumu_diagram_worker` | 独立 Mermaid 布局进程，二进制 `magumu-diagram-worker` | `src/main.rs`、`src/flowchart.rs` | [README](../../diagram-worker/README.md) | `cargo test -p magumu_diagram_worker` |

## 示例与模块入口

| 目录 | 包名 | 职责 | 关键入口 | 文档 | 主要验证 |
|---|---|---|---|---|---|
| `example/` | `example` | 仅通过公开 API 使用内核的两个示例 | `src/main.rs`、`src/bin/` | [README](../../example/README.md) | `cargo run -p example` |
| `dual-components/` | `composition_dual_components` | 同一业务组件的内置与原生双部署示例 | `src/deployment.rs` | [双部署](../compat/PORTABLE.md) | `cargo test -p composition_dual_components` |
| `dual-components-module/` | `composition_dual_components_module` | 双部署示例的 cdylib 入口 | `src/lib.rs` | 父 crate 文档 | `pty_dual_components.py` |
| `vcs-module/` | `magumu_vcs_module` | VCS 提供者的薄 cdylib 入口 | `src/lib.rs` | [VCS 指南](../agent/VCS.md) | 父 crate + `pty_components.py` |

## 非成员目录

| 目录 | 作用 |
|---|---|
| `rules/` | ast-grep 规则与说明，配置入口 `sgconfig.yml` |
| `rule-tests/` | 规则正反例与诊断快照 |
| `scripts/` | `dev-run` 临时装配、行宽检查与小工具 |
| `test-support/` | 跨 crate 测试辅助，例如语言夹具 |
| `config/editor-tests/` | JSON Schema 编辑器互操作与诊断验证 |
| `utils/` | 占位目录，目前只有 `.gitkeep` |
| `doc/` | 说明文档；本文件所在目录 |
| `agent/prompts/` | 内置提示词，随发行包分发 |
| `app/{roles,presets,tools,components}/` | 角色、预设、工具和组件清单资源 |

## 依赖方向

下图只保留主要方向，细节以各 `Cargo.toml` 为准。

```text
core
 ├── compat ── compat-macros
 │     └── host ── config
 ├── compat-native ── language-lua / *-module
 └── compat-lua

host + agent + knowledge + vcs-provider + i18n
        └── tui ── app
        └── mcp / acp / document-* / syntax / tool-presenter / theme
```

规则：

- `core` 不依赖任何工作区成员。
- `compat` 依赖 `core` 与派生宏；`host` 组合 `core`、`compat`、`config`。
- `agent` 依赖 `host`、`config`、`knowledge`、`vcs-provider` 及语言兼容层。
- `tui` 依赖 `agent`、`host`、`i18n`、主题、展示器与语法引擎。
- `app` 依赖业务层与全部发行模块；协议 crate 只提供 DTO。
- `*-module` 依赖父 crate 与 `compat-native`，保持薄入口。

## 改动影响面

| 改动位置 | 需要同时检查 |
|---|---|
| `core/` | `compat`、`host`、`agent`、`tui` 的生命周期与清理测试 |
| `compat/`、`compat-macros/` | 组件接口指纹、portable 与 native 双部署、`doc/compat/` |
| `host/` | `agent`、`tui`、`app` 的装配与 Scope 测试 |
| `agent/` | `tui`、`app`、协议文档、模型/工具/权限回归 |
| `tui/` | 按键、场景、协议文档与真实 PTY 脚本 |
| `app/` | 配置 Schema、来源信任、日志、打包清单与 PTY |
| 任意 `*-module/` | `app/distribution.json`、模块清单、打包验收 |
| 协议 crate | 宿主与模块同时重建，更新 `doc/agent/PROTOCOL.md` 或对应协议文档 |

## 构建顺序

```sh
cargo build -p magumu -p magumu_diagram_worker --bins
cargo build -p composition_language_lua -p magumu_mcp_module -p magumu_acp_module
```

发行构建由 `app/package.sh`（Windows 为 `app/package.ps1`）统一选择包列表、
导出 Schema/参考文档并调用 `release_inventory.py package`。模块清单和安装细节见
[RELEASE.md](../RELEASE.md)。
