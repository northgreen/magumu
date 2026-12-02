# 工作区整改交接

本文件记录一次跨多个阶段的整改工作的进度与剩余任务。
整改全部完成后删除本文件。

## 当前状态

已完成并提交：

- 阶段二：生产路径的 snapshot 索引改为显式错误；定向回归通过
- 阶段三：异步路径的 create_dir/canonicalize/remove_file 已移出阻塞
  调用；VCS 创建与回收改用 tokio fs
- 阶段四：终端清理提取为 `cleanup_terminal`，逐视图收集失败
- 阶段五：`task_budget` 删除空绑定；Provider 审计不再 assume Some
- 阶段七：新增 `make check`，串起行宽报告、rustfmt、严格 Clippy 和
  `rust-component-inline-control-flow`
- 阶段八：所有 `unsafe` 块都有 SAFETY 注释，`pty.rs` 记录 fd 所有权
  与共享 `O_NONBLOCK` 语义
- 阶段九：根 README 与 AGENTS 增加入门路径；工作区
  `RUSTDOCFLAGS='-D missing_docs -D warnings' cargo doc` 通过；
  补齐 `/btw`、`/withdraw`、`/input-edit`、`/inputs` 的本地化
- 阶段六（进行中）：`tui/src/state.rs::command` 421→109，
  `dispatch.rs::command` 713→102，`runner/engine.rs::worker` 679→44，
  `app/src/main.rs::run` 762→58，
  `coordinator.rs::start_host_with_knowledge` 591→23，
  `runner/policy.rs::authorize` 426→96

仍未完成：

- 阶段六：HANDOFF 点名的六个最严重函数已全部拆分；按 120 行阈值
  仍有约 74 个长函数
- 阶段七：行宽报告仍有约 2980 行，主要在 Markdown、Python 和不可
  格式化的 Rust 字符串/注释
- 阶段三：`vcs-provider`、`tui/diagram`、Windows ACP worker 仍各有一处
  同步忙等，需要结合调用边界改异步或条件变量

## 背景

对工作区做完整审查后确认：lint 层面欠债很少，问题集中在三处——
真实的状态发布缺陷、规范（`AGENTS.md`）缺少自动化门禁，以及由此
长期累积的结构与文档欠债。

整改目标按优先级排列：

1. 修正会丢数据或让单写者崩溃的缺陷
2. 建立机械化门禁，阻止规范继续退化
3. 偿还结构欠债（上帝函数、行宽、阻塞 IO）
4. 重写文档与文档注释，核心是让新贡献者能上手

## 重要更正

审查初稿里写了「clippy 全工作区零告警」，这是**错的**。

当时通过 rtk 过滤层运行 `cargo clippy --workspace --all-targets`，
它的退出码是 0，于是被当成干净。实际上项目在 `AGENTS.md` 里规定的
门禁是：

```sh
cargo clippy --workspace --all-targets -- -D warnings
```

加上 `-D warnings` 后该命令**退出码 101**，有 3 个 error（由 7 条
warning 升级而来），全部是既有问题，与本次改动无关：

| 文件 | 问题 |
|---|---|
| `acp-module/src/bridge.rs:14` | `enum Action` 变体体积差异过大 |
| `app/src/sources/trust.rs:456` | `items after a test module` |
| `agent/src/context.rs:612` | `items after a test module` |
| `agent/src/runner/inspection.rs:29` | `items after a test module` |
| `agent/src/tools/file_read_index.rs:16` | `items after a test module` |
| `agent/src/tools/file_read_tests.rs:25` | `unneeded return statement` |

接手时请以 `-D warnings` 的结果为准。

## 已完成

### 提交 `nqqsxvqk` — fix(agent): publish task creation once with complete state

修正两个真实缺陷，根因同为 `agent/src/dispatch.rs` 的 `command()`
通过 `self.command(...)` 递归复用其他命令臂，导致内层提前发布。

`Engine::publish(EventKind::Changed)`（`agent/src/coordinator.rs`）
会克隆整份 `Snapshot` 压入 `checkpoints`，再由
`agent/src/checkpoint.rs` 逐条写进日志。内层提前发布因此把中间态
固化进了回放记录。

- `CreateTaskWithContent` 先发布再补写 `blocks`，附件既不进事件也
  不进日志。TUI 带图片附件创建任务走的正是这条路径
  （`tui/src/state.rs:1265`）。
- `StartTask` 先发布默认预算的未分配任务，再覆盖成真实预算与归属，
  一次操作写出两条日志记录，其中第一条不自洽。

做法是把任务构造提取成不发布的 `Engine::insert_task(TaskDraft)`，
由三个命令臂在状态完全就绪后各自发布唯一一次 `Changed`。继承逻辑
同时拆成具名的 `inherited_authority` 与 `inherited_ceiling`。

新增回归测试 `agent/tests/task_publication.rs`，直接读回日志里的
每条快照记录断言自洽性。该测试已验证：还原成旧实现后会失败。

### 提交 `mpxqqvps`

`Snapshot` 的 `runs` / `tasks` / `agents` / `roles` / `sessions` 都
是 `BTreeMap`，`map[&key]` 在键缺失时 panic。单写者一旦 panic，整个
协调器连同所有在跑的 Agent 会一起终止，这与 `AGENTS.md` 末行「让
agent 一直跑下去」冲突。

在 `agent/src/coordinator.rs` 新增三个具名解析器：

```rust
pub(crate) fn role_of(&self, name: &str) -> Result<&Role>
pub(crate) fn run_of(&self, run: Id) -> Result<&Run>
pub(crate) fn agent_of(&self, agent: Id) -> Result<&Agent>
```

已改完的文件：

- `agent/src/runner/policy.rs`（安全关键路径）
- `agent/src/permission/policy.rs`
- `agent/src/permission/domains.rs`
- `agent/src/runner/capabilities.rs`
- `agent/src/runner/external.rs`
- `agent/src/runner/engine.rs` 的 `WorkerEvent::ToolDone` 分支
- `agent/src/scheduler.rs`

`scheduler.rs` 另外修了两处：悬空依赖 `tasks[dep]` 会崩溃调度器，
改为按未完成处理继续阻塞；`let _ = self.resolve_agent_model(id)`
静默吞错，改为保留尽力而为语义并记录 debug 日志。

当前 `cargo check -p magumu_agent` 与 `cargo clippy --workspace
--all-targets`（不带 `-D warnings`）均通过。

## 剩余任务

### 阶段二（续）：索引 panic

生产代码仍有 **59 处**，分布为 `agent/src` 55 处、`tui/src` 4 处。
按文件：

```
agent/src/subagent.rs            7
agent/src/dispatch.rs            8
agent/src/runner/engine.rs       8   （ToolDone 以外的部分）
agent/src/runner/inspection.rs   5
agent/src/coordinator.rs         4
agent/src/scheduler.rs           4   （sessions/runs，本轮未覆盖）
agent/src/task_budget.rs         2
agent/src/btw_snapshot.rs        2
agent/src/run_control.rs         2
其余单处：btw.rs、context_tools.rs、task_completion.rs、
          knowledge/search.rs、knowledge/tools.rs、
          runner/history.rs、runner/external.rs、
          permission/domains.rs
tui/src/notifications.rs         1
tui/src/state.rs                 1
tui/src/components/stream_events.rs 1
tui/src/components/content.rs    1
```

定位命令：

```sh
grep -rn --include='*.rs' -E 'snapshot\.(runs|roles|agents|tasks|sessions)\[' \
  */src | grep -vE '_tests\.rs|/tests\.rs|approval_regressions'
```

处理原则：函数返回 `Result` 时改用 `role_of` / `run_of` /
`agent_of` 或 `.get().ok_or(Error::Cancelled)?`；函数返回 `()` 时
用 `let Some(..) else { return; }` 并写明为何丢弃是安全的。确实由
紧邻校验保证存在的索引可以保留，但必须补注释说明该不变量。

### 阶段三：async 中的阻塞文件 IO

单线程 `LocalSet` + `Rc`/`RefCell` 架构，阻塞调用会卡死整个执行器。
7 处生产站点：

| 位置 | 调用 |
|---|---|
| `vcs-provider/src/mutations.rs:199` | `remove_dir_all` ← 最严重 |
| `vcs-provider/src/mutations.rs:34` | `create_dir` |
| `acp-module/src/provider.rs:33` | `canonicalize` |
| `acp-module/src/provider.rs:115` | `canonicalize` |
| `app/src/components/trust.rs:137` | `canonicalize` |
| `app/src/components/mod.rs:281` | `canonicalize` |
| `mcp/src/oauth/store.rs:156` | `remove_file` |
| `app/src/mcp/declarations.rs:66` | `remove_file` |

另有生产路径上的忙等轮询可以一并处理：
`vcs-provider/src/command.rs:185`（5ms × 最多 30 秒）、
`tui/src/diagram/process.rs:181`（2ms）、
`acp/src/stdio/windows_worker.rs:170`（1ms）。

### 阶段四：ast-grep 结构规则命中

```
tui/src/embedded_terminal/service.rs:286
  warning[rust-component-inline-control-flow]
```

`activate()` 把终端会话的全部清理逻辑埋在三层嵌套闭包里
（`endpoint(move || ... Box::pin(async move { ... Box::new(move || ...) }))`），
正是 `AGENTS.md` 点名禁止的「清理藏在嵌套闭包中」。同一块里
`service.rs:299` 的 `let _ = detach_views(&mut ui, *id);` 在关闭路径
上吞掉了每个视图的分离错误。

### 阶段五：零散问题

- `agent/src/task_budget.rs:162` `let _ = execution;`
  预算检查函数收了 `execution` 参数却显式丢弃。要么缺了一项校验，
  要么该参数应当删除——需要确认原始意图。
- `agent/src/components/providers.rs:579`
  `decision.as_ref().unwrap()` 由上一行的 `is_some_and` 保证安全，
  但结构脆弱，改 `if let` 更稳。

### 阶段六：上帝函数

158 个函数 ≥120 行。与 `AGENTS.md`「注册、方法分派、清理和复杂投影
不能藏在嵌套闭包中」冲突。最严重的六个：

| 行数 | 位置 |
|---|---|
| 710 | `app/src/main.rs:53` `fn run` |
| 693 | `agent/src/dispatch.rs:33` `fn command` |
| 601 | `agent/src/runner/engine.rs:184` `fn worker` |
| 529 | `agent/src/coordinator.rs:403` `fn start_host_with_knowledge` |
| 393 | `tui/src/state.rs:780` `fn command` |
| 377 | `agent/src/runner/policy.rs:128` `fn authorize` |

具体观察：

- `app/src/main.rs:53` 占满 775 行文件的 91%，混合子命令分派、手写
  argv 解析（约 25 个 `mut` 局部）、帮助文本与装配。另外
  `std::env::args()` 在 `main.rs:55,58,61,62,64,65` 被重复构造 6 次。
- `agent/src/dispatch.rs:33` 有 44 个 match 臂，只有 11 个干净委派给
  具名方法，其余 33 个内联实现。重构做了一半就停了，本次整改又补回
  三个（`StartTask`、`CreateTask`、`CreateTaskWithContent`）。
- `agent/src/runner/policy.rs:128` 是安全关键路径，377 行里混杂
  schema 校验、`btw.parent` 特例、auto-grant 记账和十几分支的工具名
  分派；局部变量用 `r` / `a` / `t` 单字母命名，可审计性差。

复刻统计的脚本思路：按 `fn` 起始到花括号配平计行数，阈值 120。

### 阶段七：门禁与行宽

**这一项是前面所有问题的根因，建议优先于阶段六完成。**

目前没有任何自动化检查：

- 没有 `.github/workflows`，没有 CI
- `.git/hooks/` 只有 sample，无活动钩子
- `Makefile` 只有 `install` / `uninstall` / `package`
- `scripts/check_line_length.py` 存在，却没有任何东西调用它

建议给 `Makefile` 加 `check` 目标，串起：

```sh
python3 scripts/check_line_length.py
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
ast-grep scan --filter '^rust-component-inline-control-flow$' \
  --error=rust-component-inline-control-flow --report-style short
```

注意 `-D warnings` 当前会失败，需要先清掉本文件开头列出的 6 处。

行宽违规现状（`python3 scripts/check_line_length.py`）：

```
扫描 1537 个文本文件；1227 个文件有超过 80 字符的行，共 8535 行
  src   715 文件 / 5286 行
  tests 512 文件 / 3249 行
```

违规最多的文件与上帝函数高度重合，两者适合一起处理：

```
61  tui/src/state.rs            43  agent/src/dispatch.rs
50  agent/src/runner/engine.rs  41  agent/src/coordinator.rs
48  app/src/main.rs             32  agent/src/runner/policy.rs
46  agent/src/runner/worker.rs
```

规范文档自身也违规：`agent/AGENTS.md` 43 行、
`tui/src/components/AGENTS.md` 39 行、`app/AGENTS.md` 32 行。

### 阶段八：`unsafe` 注释

104 个 `unsafe` 块中 37 个缺少 SAFETY 注释，违反「要有完善的注释」。
集中在 `tui/src/embedded_terminal/pty.rs`：`:60`、`:61`
（`File::from_raw_fd`，fd 所有权语义）、`:64`、`:76`（`pre_exec`，
要求异步信号安全）、`:105`、`:107`、`:154`、`:169`、`:172`。

`pty.rs:104-110` 另有一处隐含语义未记录：`O_NONBLOCK` 设在
`master.try_clone()` 上，但该标志属于 open file description，会同时
作用于 `session.master`。行为是对的，没有写下来，后续在 `master`
上做阻塞写的人会意外拿到 `EAGAIN`。

### 阶段九：文档与文档注释

这是用户要求的重点：**以教会新贡献者参与本项目为核心，由浅入深**。

尚未开始。涉及：

- 根 `README.md`（2.0K）：面向使用者，应先说清这个项目是什么、能
  做什么，再逐步引入架构
- 根 `AGENTS.md`：规范本身可读，但缺少「从零开始怎么跑起来、怎么
  改一处代码、怎么验证」的入门路径
- 各目录 `AGENTS.md`：`agent/`、`app/`、`tui/`、`core/`、
  `compat-native/`、`knowledge/`、`acp/` 等
- 公开 API 的文档注释：40 个 crate，重点是 `core`、`compat`、
  `agent`、`tui` 的对外类型与入口函数

写作须遵守根 `AGENTS.md` 的「文档用语规范」：

- 不可自设误解（上文没提到 A 时，不写「不是 A 而是 B」）
- 不可使用否定排比，改用否定并列句
- 介绍性文档由浅入深，逐步引导

## 验证方法

```sh
# 本次已改动范围的回归
cargo test -p magumu_agent --test task_publication
cargo test -p magumu_agent --test task_execution

# 全局门禁（当前 -D warnings 会失败，属既有问题）
cargo clippy --workspace --all-targets -- -D warnings
python3 scripts/check_line_length.py
ast-grep scan --filter '^rust-component-inline-control-flow$' \
  --report-style short
```

全量测试代价极其昂贵，验收只跑关心的测试与 lint。

## 版本控制注意事项

本仓库是 **Jujutsu（jj）** 仓库，`.jj/` 与 `.git/` 并存。
对它执行 git 写操作会损坏数据。

- 用 `jj st` / `jj log` / `jj diff` 查看状态
- 用 `jj desc -m "..."` 写提交信息，`jj new -m "..."` 开新提交
- 避免交互式命令（`jj split`、`jj squash -i`、`jj resolve`）
- 提交信息沿用仓库既有的 conventional commits 英文格式，
  例如 `fix(agent): ...`、`style(app): ...`

按根 `AGENTS.md`：自己产生的变化保持历史线性，优先变基而非复制提交。
