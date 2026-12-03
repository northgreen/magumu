# 排错指南

## 0. 先收集三样证据

1. **完整错误文本**：CLI 的 stderr、TUI 的状态行或日志里的首个错误。
2. **来源清单**：`magumu --config-sources` 与 `magumu --instruction-sources`
   会打印实际来源后退出，不启动模型、日志或 Journal。
3. **诊断日志**：Linux 默认在 `~/.local/state/magumu/logs/diagnostic.jsonl`；
   用 `--log-level debug` 重跑，或用 `--log-dir PATH` 指定位置。

日志、网络审计和 Journal 是三套独立存储。`--no-log` 只关闭诊断日志，
不影响网络审计和业务历史。

## 1. 启动与配置

**配置被拒绝**

- 用户配置是严格 JSONC：重复键、未知字段、根 `version`、
  `Provider.adapter_version` 和非法 `null` 都会在加载时拒绝。
- 用 `magumu config check --config FILE` 复现；需要定位组件时加
  `--component ID`。
- `.jsonc` 与 `.json` 同时存在会报歧义；保留一个候选。
- 字段说明与默认值由所属组件的 Schema 提供，参考
  [配置指南](app/CONFIGURATION.md)。

**项目来源反复要求审查**

- 批准绑定 worktree 身份与来源摘要；目录移动、来源变化或撤销后需要重审。
- `--trust-project` 本次批准，`--review-project` 重新审查，
  `--restrict-project` 撤销并保持受限。
- 运行期来源变化沿正常关闭链退出，不会静默换用新来源。

**旧目录或旧格式**

- `magumu migrate` 默认 dry-run；确认输出后再加 `--apply`。
- 可用 `--project PATH` 指定项目。迁移在业务启动前执行，不改写未知文件。

## 2. 模型与网络

**请求失败或中断**

诊断日志里优先找这些事件：

- `model_transport_error`：`phase` 区分响应头与响应体，`reason_chain` 是脱敏分类链，
  计数显示中断前收到的字节、块或帧。
- `model_stream_protocol_error`：区分 SSE 坏帧与缺少结束标记。
- `model_stream_stopped.completed`：是否验证到完整终态。

日志不包含 URL、密钥或正文，导出时也按同一规则脱敏。

**重试与超时**

- 重试规则按 Provider 配置预编译；收到模型事件后冻结重放，不自动重试可能产生副作用的工具。
- `connect_ms`、`response_headers_ms`、`read_idle_ms` 分别控制连接、响应头和读取空闲；
  显式 `null` 禁用对应阶段，`0` 与不可表示时限会被拒绝。
- 401/403 和本地硬错误走明确失败，调整重试次数不会修复凭据或配置错误。

**模型或 Provider 不可见**

```sh
magumu models list
magumu models discover --provider NAME
```

TUI 中用 `/model Provider/Model` 选择。新增 Provider 不会覆盖同名配置或自动切换 agent。

**凭据问题**

- 支持 `api_key_env`、直接 `api_key` 和可信 argv 命令；三者互斥。
- 获取发生在首次真实 HTTP 前；启动和配置查询只校验声明。
- 错误与日志出口按最长优先脱敏；需要排查时确认环境变量在宿主进程中可见。

## 3. 指令、技能与预设

**看不到项目指令**

- 运行 `magumu --instruction-sources` 查看发现结果；TUI 用 `/config-sources`
  和 `/inspect instructions`。
- 指令来源按全局配置目录、可信项目祖先链和 `.magumu/APPEND_SYSTEM.md` 组合；
  项目来源未获信任时不会进入清单。
- 修改磁盘不会自动更新已冻结快照；执行 `/inspect instructions reload`，
  全部作用域成功后原子发布新代次。任一文件失败会保留旧快照。

**格式歧义或元数据错误**

- 同一入口出现多个候选格式会返回 `AmbiguousFormat`；删除多余文件或调整扩展名。
- 元数据超过 16 KiB、重复字段或未知业务字段会返回明确错误。
- 可选格式由 `documents.optional_formats` 控制；缺少官方格式模块时只保留内置 Markdown 与 Org。

**指令预算超限**

- 首次准备新作用域超限返回 `TooLarge`，候选不会缓存；重载任一作用域超限会保留旧快照。
- 用检视页查看每个作用域的路径、字节和摘要，再决定精简哪一层。

## 4. 组件与动态模块

**组件加载失败**

- 用 `scripts/dev-run --list` 查看发行清单中的组件名与 role。
- 临时装配用 `scripts/dev-run --component NAME -- --memory`；`--all` 只装配发行扩展。
- 模块路径、SHA-256、接口主版本、清单声明和代码租约都会在加载前核对。
- 全产品权限需要 `--trust-component 清单.json` 显式批准；普通组件只获得清单声明的能力。

**模块可见性**

```sh
magumu modules list
magumu modules verify
```

`verify` 对纯数据组件执行业务探测并排空 ABI 工作线程；失败会给出模块和阶段。

**卸载或重载后旧调用失败**

这是代次保护：旧对象、旧 action、旧命令和旧注册在退役后返回明确错误。
重新发现并获取新代次句柄；必要时重启宿主，让业务状态与代码代次一起更新。

## 5. TUI 与终端

**界面没有启动**

- 无 TTY 或需要脚本化时用 `--headless`。
- 真实终端测试需要构建后的 `magumu`，并准备 `python3 app/tests/pty_smoke.py` 的环境。
- 启动失败先看 stderr；日志写入用户状态目录，不直接写终端。

**退出后终端状态异常**

正常关闭会恢复光标、备用屏幕和原始模式。异常终止后可以重置终端，或用
`python3 app/tests/pty_smoke.py` 验证真实终端路径。

**按键或命令没有反应**

- `/keymap` 查看当前定义，`/describe-key` 解释按键。
- 扩展注册的命令和 Action 受 owner 代次与授权约束；重载后旧句柄失效。
- 只读或受限模式会拒绝管理命令，状态行会给出原因。

## 6. 知识库

- 知识维护默认关闭；`/knowledge-status` 显示开关、预留额度、实际 usage 和最近错误。
- 关闭时不创建后台维护任务或发送后台模型 HTTP。
- 语义检索需要显式配置 `retrieval`；维护预算与 embedding/rerank 共用窗口字段。
- 事实、note 和 primer 的发布需要来源、revision 和事务确认；SQLite 发布记录不等于投影已提交。

## 7. 网络审计

- 默认只保存脱敏生命周期元数据；`capture.enabled` 才保存正文或结构。
- `required` 模式在开始记录保存失败时拒绝发送；`best_effort` 继续业务并记录缺口。
- TUI 用 `/inspect network` 列请求，`body ID PART` 分页读取，
  `export ID /绝对路径` 导出 0600 JSONL。
- 审计不替代诊断日志；`--no-log` 后仍可在 `network-audit/` 查看记录。

## 8. Journal、附件与工作区

- `--journal PATH` 指定业务历史，`--memory` 留在内存；两者互斥。
- Journal 使用独占锁；另一个进程占用时会明确报错。
- 附件存储有字节、数量和尺寸上限；显式 GC 需要调用方提供完整引用。
- 工作区写操作共享规范化路径锁；重叠的可写根会互斥，只读角色可以共享目录树。
- 任务完成不会自动合并代码；用正常版本管理操作审查和合并工作区。

## 9. 仍然无法定位

按 [TESTING.md](TESTING.md) 选择最小复现命令，并保留：

- 完整错误文本与 `--log-level debug` 的相关片段
- `--config-sources`、`--instruction-sources`、`modules list` 的输出
- 最小配置、最小工作区和复现步骤

需要读代码时，从 [ARCHITECTURE.md](overview/ARCHITECTURE.md) 的“代码导航”
找到入口，再读对应目录的 `AGENTS.md`。
