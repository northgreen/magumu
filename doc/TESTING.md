# 测试指南

## 1. 先选层级

| 改动范围 | 建议命令 |
|---|---|
| 任意代码 | `make check` |
| `core/`、`compat/`、`host/` | `cargo test -p core -p composition_compat -p composition_host`，再跑 `cargo run -p core --example example` |
| `agent/` 最小循环、事实与内存会话 | `cargo test -p magumu_agent`；`cargo run -p magumu_agent --example memory` |
| `orchestration/` 任务与业务状态 | `cargo test -p magumu_orchestration --test task_publication --test task_execution` |
| 中立模型与传输 | `cargo test -p magumu_model` |
| 应用模型桥、Adapter、重试 | `cargo test -p magumu_orchestration --test providers --test adapter_lua` |
| 工具默认合同 | `cargo check -p magumu_tools_provider --lib --no-default-features` |
| 工具运行实现 | `cargo test -p magumu_tools_provider --features runtime` |
| 业务协议 DTO | `cargo test -p magumu_orchestration --test typed_protocol --test page_wire` |
| 上下文与压缩 | `cargo test -p magumu_orchestration --test context_materialization --test context_historian --test compression_timeout` |
| `tui/` | `cargo test -p magumu_tui`，再跑对应 PTY |
| `app/`、配置、来源 | `cargo test -p magumu`，`config check`，再跑对应 PTY |
| `knowledge/` | `cargo test -p magumu_knowledge`，`pty_knowledge.py` |
| `mcp/`、`acp/` | 对应 crate 测试，`pty_mcp.py`、`pty_acp.py` |
| 文档格式 | `cargo test -p magumu_document_formats`，`document_formats_cli.py` |
| 动态模块与发行 | `pty_components.py`，`local_install.py`，`packaged_*.sh` |

## 2. 快速门禁

```sh
make check
```

包含：

- 单行代码宽度报告（文档不强制 80 字）
- `cargo fmt --all --check`
- 严格 Clippy：`cargo clippy --workspace --all-targets -- -D warnings`
- ast-grep 组件内联控制流规则

全量 `cargo test --workspace` 代价很高。日常验收按改动范围选择定向测试；
提交前至少让 `make check` 通过。

仅运行单元测试时显式使用 `--lib`，集成测试使用 `--test 目标名`；过滤词主要
限制执行的用例，构建范围由测试目标选择控制。测试程序和依赖变体的日常保留、
共享 target 协调及回收后复验见
[构建缓存与产物回收](CONTRIBUTING.md#6-构建缓存与产物回收)。

## 3. 单元与集成测试

每个 crate 的测试位于 `tests/` 或源码内 `#[cfg(test)]` 模块：

```sh
cargo test -p magumu_agent
cargo test -p magumu_orchestration --test task_publication
cargo test -p magumu_tui --test framework
cargo test -p composition_config
cargo test -p composition_native --test dynamic
```

工作区测试目录包括：`acp`、`agent`、`app`、`compat`、`compat-lua`、`compat-native`、
`config`、`core`、`diagram-worker`、`host`、`knowledge`、`language-lua`、`model`、`orchestration`、`tools-provider`、`mcp`、
`mcp-protocol`、`syntax-engine`、`theme-module`、`tui`、`vcs-provider`。

## 4. 属性测试

解析、合并、序列化、分页和协议映射大量使用 `proptest`。属性测试随所属 crate
运行，不需要单独命令。新增不变量时优先写属性测试；固定输入用于复现真实事故。

## 5. 本地回环模型

模型与 Provider 测试只连接本机回环服务，费用准入、重试、流式分片、错误分类
都在测试内模拟。测试套件不会请求付费模型。

```sh
cargo test -p magumu_model
cargo test -p magumu_orchestration --test providers
cargo test -p magumu_orchestration --test adapter_lua
cargo test -p magumu_orchestration --test model_timeouts
```

真实付费调用需要用户显式配置；提交前不要留下依赖外部网络的测试。

## 6. 真实终端（PTY）

PTY 测试启动真实 `magumu` 进程，通过伪终端驱动按键和渲染，验证单元测试覆盖不到的
启动、界面、审批、终端恢复和关闭顺序。

准备：

```sh
cargo build -p magumu
python3 app/tests/pty_smoke.py
```

脚本都在 `app/tests/`，按行为分组：

| 类别 | 代表脚本 |
|---|---|
| 启动与基础交互 | `pty_smoke.py`、`pty_conversation.py`、`pty_batch_two.py` |
| 审批与权限 | `pty_approval.py`、`pty_auto_approval.py`、`pty_permissions.py`、`pty_authority.py` |
| 项目来源与信任 | `pty_project_trust.py` |
| 按键与窗口 | `pty_keymap.py`、`pty_presentation.py`、`pty_output_selection.py` |
| 模型与 Provider | `pty_model_controls.py`、`pty_model_defaults.py`、`pty_model_error.py`、`pty_provider_availability.py` |
| 上下文与恢复 | `pty_context_usage.py`、`pty_long_output.py` |
| 组件与模块 | `pty_components.py`、`pty_dual_components.py`、`pty_official_themes.py` |
| MCP 与 ACP | `pty_mcp.py`、`pty_acp.py`、`pty_network_audit.py` |
| 知识库 | `pty_knowledge.py` |
| 文档格式 | `pty_document_formats.py` |
| 语言与本地化 | `pty_localization.py`、`pty_locale_interaction.py` |
| 任务与运行控制 | `pty_run_control.py`、`pty_resources.py` |
| 打包与邻接安装 | `pty_packaged_diagram.py`、`packaged_presentation.sh` |

PTY 脚本依赖 `pyte`，通常使用隔离的 `HOME`、`XDG_*` 和临时工作区。失败时先看脚本输出和临时目录，
再检查 `--log-level debug` 的日志。

## 7. 打包、安装与发行

```sh
python3 app/tests/distribution_inventory.py
python3 app/tests/distribution_build_contract.py
python3 app/tests/local_install.py
bash app/tests/packaged_presentation.sh
bash app/tests/packaged_diagram.sh
```

这些脚本验证发行清单哈希、文件布局、安装候选、`current` 指针、模块邻接安装与
卸载顺序。需要先准备 release 目录时，按脚本头部说明传入路径。

MCP、VCS、文档格式和双部署示例的动态入口使用同包 cdylib example：

```sh
cargo build -p magumu_mcp --example magumu_mcp_module
cargo build -p magumu_vcs_provider --example magumu_vcs_module
cargo build -p magumu_document_formats --example magumu_document_formats_module
cargo build -p composition_dual_components --example composition_dual_components_module
```

业务 lib 为 rlib；example 产物位于对应 profile 的 `examples/`，安装位置为 `modules/`。
构建目标以 `app/distribution.json` 的 format 2 / `build_targets` 为准，发布 manifest 保持 format 1。

## 8. 命令行与迁移

```sh
python3 app/tests/document_formats_cli.py
python3 app/tests/migration_cli.py
python3 app/tests/dev_run.py
python3 app/tests/model_catalog_discovery.py
python3 app/tests/model_catalog_runtime.py
```

这些脚本验证 `config`、`migrate`、`models`、`scripts/dev-run` 等命令的离线行为。

## 9. 测试数据规则

- 默认使用属性测试、临时目录和隔离用户状态根。
- 固定数据只在复现真实事故时使用，并在测试名或注释里标明来源。
- 模型测试连接本地回环服务；凭据使用临时值。
- 测试结束清理临时工作区；失败时保留的目录在输出中明确给出。
- 需要真实终端的测试在无 TTY 环境跳过或显式失败，不用假终端掩盖问题。

## 10. 平台与资源

主要验证平台是 Linux。Windows 与 macOS 保留兼容代码和部分测试，
平台相关行为（图片、剪贴板、进程组、安装器）在对应文档里标注验证范围。

开发和测试配置关闭调试符号与增量编译，以限制磁盘占用。不要为了一次测试重新启用
数 GB 的缓存。

## 11. 失败排查

1. 先读测试输出的第一个失败断言和临时目录路径。
2. 单元测试失败时缩小到单个 `--test` 或单个测试名。
3. PTY 失败时检查终端恢复、审批顺序和关闭等待；必要时用 `--log-level debug` 重跑。
4. 打包失败时先运行 `distribution_inventory.py` 校验清单，再检查模块与资源路径。
5. 需要人工复现时使用 `--memory` 和隔离 `HOME`，避免污染真实状态目录。
