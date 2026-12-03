# 系统架构

读者：已经跑过根 README 的“五分钟”，准备理解代码或做跨目录改动的人。
读完后应能回答三个问题：系统分成哪几层，一次请求经过哪些组件，改动应该落在哪一层。

前置阅读：[CONCEPTS.md](CONCEPTS.md) 的术语表、[REPO_MAP.md](REPO_MAP.md) 的目录职责。

## 1. 系统边界

Magumu 是一个本地多 agent 编码运行时。它把模型、工具、权限、持久历史和界面放进
同一个可组合应用，并允许组件以 Rust、Lua 或原生动态库三种方式部署。

运行形态：

- `magumu`：主程序，包含全屏 TUI 与无界面模式。
- `magumu-diagram-worker`：独立的 Mermaid 布局进程，由 TUI 按需启动。
- 原生模块：`.so`/`.dylib`/`.dll`，通过稳定 C ABI 加载，享受受管代码租约。
- Lua 组件：由 `composition_language_lua` 动态库提供解释器，脚本在宿主线程内执行。
- ACP 外部 agent：由 `acp` 后端按协议启动的子进程，作为完整执行后端接入。

组件按“可信进程内代码”处理。项目来源、组件清单和凭据分别经过宿主信任审查。

## 2. 分层

| 层 | 目录 | 职责 |
|---|---|---|
| 组合内核 | `core/` | Component/Activation、Context、Effect/Undo、Scope、代次、清理与故障状态 |
| 契约与配置 | `compat/`、`config/` | 语言无关的接口、值、对象、可调用句柄；严格 JSONC、Schema、合并与绑定 |
| 宿主 | `host/` | `Application` 组合根、服务装配、调用作用域、配置与所有权权威 |
| 语言与模块 | `compat-native/`、`compat-lua/`、`language-lua/` | 稳定 C ABI、嵌入式 LuaJIT、可独立发行的语言后端 |
| 业务运行时 | `agent/`、`knowledge/`、`vcs-provider/`、`mcp/`、`acp/`、`document-reader/`、`syntax-engine/`、`tool-presenter/`、`i18n/` | 角色与工具循环、上下文、知识、版本控制、协议边缘、文档读取、语法与展示 |
| 界面与应用 | `tui/`、`app/` | Buffer/Window/Tab 客户端、CLI、配置目录、来源信任、日志、装配与关闭 |
| 发行模块 | `*-module/`、`theme-module/` | 薄 cdylib 入口，把业务组件导出为动态模块 |

依赖方向保持单向：`core` 提供内核；`compat` 与 `config` 建立在 `core` 之上；
`host` 组合两者；`agent`、`tui`、`knowledge` 等业务层使用 `host`；
`app` 装配全部业务层并拥有进程入口。协议 crate（`*-protocol/`）只放 DTO，
供宿主与模块共享。

## 3. 进程与执行模型

主程序使用单线程 Tokio 运行时加 `LocalSet`：

- 模型、工具、Lua 和宿主装配都可以持有 `Rc` 等非 `Send` 对象。
- 模型请求和工具执行在 `LocalSet` 内异步等待，协调器不阻塞在会反向请求授权的服务上。
- TUI 与 agent 共享同一个 `Application`，界面状态由 `Desktop` 单写者管理，
  业务状态由 `Coordinator` 单写者管理。

跨出单线程的边界：

- 原生模块通过 C ABI 加载，调用经兼容层串行化，卸载等待代码租约和真实排空。
- 阻塞文件、进程与资源采样操作进入受管阻塞池，协作式取消后仍等待真实收尾。
- Mermaid 布局在独立 worker 进程执行，主进程只处理协议和渲染结果。
- ACP 外部 agent 是独立子进程，stdio 连接由 `acp` 后端管理。

## 4. 一次对话的生命周期

```mermaid
sequenceDiagram
    participant T as TUI/CLI
    participant C as Coordinator
    participant J as Journal
    participant W as Worker
    participant X as Context
    participant M as Adapter
    participant P as Provider
    T->>C: Command::SendMessage
    C->>C: 校验角色、模型、租约与预算
    C->>J: 提交检查点
    C->>W: 启动 Run
    W->>X: project(Projection)
    X-->>W: 稳定前缀与当前输入
    W->>M: generate(ModelRequest)
    M->>P: HTTP/SSE
    P-->>M: 分片、工具调用、usage
    M-->>W: ModelEvent
    W->>W: 工具批次与权限复核
    W-->>C: 事件、完成事实、请求快照
    C->>J: 提交检查点
    C-->>T: Snapshot 与事件
```

展开说明：

1. **输入**：TUI 把斜杠命令或普通文本转成 `Command`，经有界通道提交给 `Client`。
   空闲时普通文本创建 `ConversationTurn`；活动 Run 中进入 FIFO 插话队列。
2. **裁决**：`Coordinator` 是业务状态唯一写者。它校验角色、模型、任务修订、
   执行租约和预算，然后写入 Journal 检查点。
3. **调度**：`Scheduler` 在全局和单模型限额内选择可运行的 agent，
   在协调器之外启动 `Worker`；不同 agent 可以并行，同一 agent 同时只有一个前台主体。
4. **上下文**：`Context` 按预算把原始消息物化为稳定前缀与当前输入。
   自动压缩、Historian 和显式重建都走同一套来源与修订校验。
5. **模型**：`ModelService` 取得 Provider 并发槽和持久费用准入，`Adapter`
   打开受管客户端并发送请求。凭据在首次真实 HTTP 前获取，事件经观察者流回 Worker。
6. **工具**：模型返回工具调用后，Worker 按批次准备，检查实时角色、权限、
   委派上限、工作区锁和注册代次，再执行。只读且声明可并行的工具最多四个并行。
7. **提交**：工具结果、助手消息、usage 和终态先形成事实，再由 Coordinator
   校验身份并写检查点；TUI 收到 Snapshot 和事件后更新界面副本。
8. **取消与关闭**：暂停、取消、交接和关闭都按合作式排空处理。
   旧 Run 停止后才转移执行权；关闭等待已接受的工作收尾，再退役组件树。

## 5. 状态与持久化

| 状态 | 位置 | 说明 |
|---|---|---|
| 业务历史 | Journal JSONL | 原始消息、任务、Run、审批、请求快照；32 MiB 后原子压缩冗余旧检查点 |
| 项目知识 | SQLite | `knowledge` 组件拥有，保存事实、note、primer 与维护记录 |
| 附件 | 用户状态目录 | 图片与工具输出，按引用和摘要管理 |
| 配置 | `--config` 或平台配置目录 | 严格 JSONC；`components` 声明动态装配 |
| 指令与技能 | 全局目录、项目 `.magumu/`、批准根 | 来源快照在启动或重载时冻结 |
| 网络审计 | `network-audit/` | 默认保存脱敏元数据；内容采集按配置开启 |
| 诊断日志 | 平台状态目录 `logs/` | 与业务历史分离，按大小轮转 |

运行 `--memory` 时 Journal 留在内存；知识库仍按配置使用独立 SQLite。
日志、审计和业务历史是三套独立存储，清理其中一套不影响另外两套。

## 6. 信任与权限

- **项目来源**：项目配置、指令、技能和预设来自工作区时，装配前需要信任审查。
  批准可以只对本次、记住当前 worktree，或保持受限。
- **组件**：动态组件清单在加载前核对目标、接口、哈希和代码租约；
  “全产品”权限需要显式批准，普通扩展只获得清单声明的能力。
- **角色与工具**：角色白名单决定模型可见工具，实时权限规则决定实际执行。
  YOLO 只替代询问，不绕过角色、工作区锁或租约。
- **凭据**：环境引用、用户直接值和可信 argv 三种来源；值只驻留有界内存，
  日志与错误出口按最长优先脱敏。
- **网络审计**：每次真实 HTTP 独立记录，默认只保存路由、状态和字节数；
  `required` 模式下记录失败会阻止发送。
- **操作系统边界**：进程工具使用显式程序与参数数组，取消时回收进程树；
  进程内原生组件按可信代码处理，文件与网络的隔离依赖权限规则和调用方约束。

## 7. 扩展点

| 想扩展 | 入口 | 指南 |
|---|---|---|
| 配置字段 | 所属组件的 `Settings` 类型与 `app/src/configuration/catalog.rs` | [ADD_CONFIG_FIELD](../guides/ADD_CONFIG_FIELD.md) |
| 模型协议 | `agent/src/components/adapter.rs` 的 `api.adapter_*/v8` | [ADD_PROVIDER_ADAPTER](../guides/ADD_PROVIDER_ADAPTER.md) |
| 工具 | `agent/src/tools.rs` 的 `ToolSpec`、`Tool`、`Tools::register` | [ADD_TOOL](../guides/ADD_TOOL.md) |
| TUI 命令与界面 | `ui.commands/v3`、`ui.actions/v3`、Buffer/Window 框架 | [ADD_TUI_SURFACE](../guides/ADD_TUI_SURFACE.md) |
| 组件或语言 | `*_module` cdylib、`distribution.json`、Lua/native 后端 | [doc/compat/COMPONENTS.md](../compat/COMPONENTS.md) |
| 指令格式 | `document-reader` 协议与 `document-formats` 组件 | [document-formats/README.md](../../document-formats/README.md) |
| wire 协议 | `agent/src/protocol`、`doc/agent/PROTOCOL.md`、`doc/compat-native/WIRE.md` | [EVOLVE_PROTOCOL](../guides/EVOLVE_PROTOCOL.md) |
| 主题、语法、工具展示 | `theme-module/`、`syntax-engine/`、`tool-presenter/` | [doc/tui/THEMES.md](../tui/THEMES.md)、[doc/tui/TOOL_PRESENTERS.md](../tui/TOOL_PRESENTERS.md) |

## 8. 代码导航

| 任务 | 先看 |
|---|---|
| 改一次模型请求或响应 | `agent/src/model.rs`、`agent/src/components/adapter.rs`、`doc/app/PROVIDERS.md` |
| 改上下文或压缩 | `agent/src/context*`、`agent/src/runner/`、`doc/agent/CONTEXT.md` |
| 改工具执行或权限 | `agent/src/tools/`、`agent/src/permission/`、`doc/agent/PERMISSIONS.md` |
| 改任务与调度 | `agent/src/coordinator.rs`、`agent/src/scheduler.rs`、`doc/agent/TASKS.md` |
| 改应用装配或来源 | `app/src/main.rs`、`app/src/sources/`、`app/AGENTS.md` |
| 改窗口、按键或渲染 | `tui/src/framework/`、`tui/src/workspace/`、`doc/tui/KEYMAP.md` |
| 改组件语义 | `core/src/`、`compat/src/`、`doc/compat/COMPONENTS.md` |
| 改原生 ABI | `compat-native/src/`、`doc/compat-native/WIRE.md` |

## 9. 继续阅读

- 目录职责与验证命令：[REPO_MAP.md](REPO_MAP.md)
- 开发流程与改动对照表：[CONTRIBUTING.md](../CONTRIBUTING.md)
- 术语细节：[CONCEPTS.md](CONCEPTS.md)
- 各子系统的完整契约：`doc/app/`、`doc/agent/`、`doc/tui/`、`doc/compat/`
