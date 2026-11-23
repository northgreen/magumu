# 配置与项目指令

应用采用严格 version 2 JSON。本文描述 2026 年的当前格式；配置、会话状态和缓存是三个独立目录

根`theme`字段支持严格的`theme/color_mode/overrides`结构，详细字段见[主题指南](../tui/THEMES.md)。分层时同名高亮assignment整体替换，其他对象仍递归合并；来源按`/theme/overrides/groups/组名`显示胜出文件，颜色与链接由展示装配一次完整编译

## 系统目录

| 平台 | 配置 | 状态 | 缓存 |
|---|---|---|---|
| Linux/其他 Unix | `$XDG_CONFIG_HOME/next-agents`，默认 `~/.config/next-agents` | `$XDG_STATE_HOME/next-agents`，默认 `~/.local/state/next-agents` | `$XDG_CACHE_HOME/next-agents`，默认 `~/.cache/next-agents` |
| macOS | `~/Library/Application Support/next-agents` | 配置目录的 `state/` | `~/Library/Caches/next-agents` |
| Windows | Known Folder API 返回的 Roaming AppData 下 `next-agents` | Local AppData 下 `next-agents/state` | Local AppData 下 `next-agents/cache` |

空 XDG 变量等同未设置；相对路径会明确报错。新建 Unix 目录使用 0700，不修改已有目录权限。Windows 使用系统当前用户目录和继承 ACL，不宣称 Unix mode 可替代 Windows ACL

发现与新布局不同的旧状态目录时只提示，绝不移动、覆盖或删除历史。通过 `--journal /旧路径/会话.jsonl` 明确打开旧会话。`--memory` 只关闭会话持久化；完全不落盘还需 `--no-log`

## 选择配置

自动模式按以下顺序加载：

1. 内置离线默认值
2. 配置目录的 `config.json`
3. 明确批准的项目根下 `.next-agents/config.json`
4. 本次 CLI 选项：工作区、Journal、日志和按键等

项目配置和指令默认不读。`--trust-project` 明确批准当前工作树的项目来源，仅对本进程有效；项目 JSON 或 AGENTS.md 不能自行授予信任。Git linked worktree 与 jj workspace 各有独立边界，另一个工作树不会继承当前批准

`--config FILE` 优先于 `NEXT_AGENTS_CONFIG`。任一显式选择存在时，它是唯一外部配置文件，不混入自动全局/项目配置。显式文件不存在或损坏直接失败；自动文件缺失可跳过，存在但损坏同样失败

对象递归合并，数组整体替换。例如后层 `roles` 会替换前层全部角色，`tools: []` 明确清空工具；`roles: []` 则违反至少一个角色的约束。省略表示继承；null 只允许在明确可空的字段，例如 `timeouts.read_idle_ms: null` 表示无限等待，不表示继承或删除

全部 JSON 对象（包括开放 `options`）拒绝重复键。固定结构拒绝未知字段；开放 options/parameters 的键由对应 Adapter/Backend 解释。每层先做结构与版本校验，不允许后续覆盖掩盖未知字段或非法 null。最终执行角色、Provider、模型、工具白名单和预算等跨字段校验

每份文件的 `components[].path` 与 `roles[].system_prompt_file` 先按该来源文件目录解析，再参与合并。CLI 相对路径仍相对启动目录，不因 `--workspace` 改变。自动来源的符号链接不能逃逸已批准根；提示词也受该根限制

```sh
cargo run -p next-agents -- --config app/config.example.json
cargo run -p next-agents -- --trust-project --memory
cargo run -p next-agents -- --demo --memory --no-log
```

`--demo` 明确跳过自动配置，与 `--config`/`NEXT_AGENTS_CONFIG` 互斥。不配置任何文件时仍保留离线演示入口

## 指令文件与请求快照

指令名固定为 `AGENTS.md`，不隐式回退到 AGENT.md 或 CLAUDE.md

- 全局：配置目录的 `AGENTS.md`
- 项目：当前 agent.workspace 所在工作树根，到明确活动目录的祖先链，每层 `AGENTS.md` 浅到深累加
- APPEND：可信项目根 `.next-agents/APPEND_SYSTEM.md` 优先；缺失或项目未批准时，回退配置目录的 `APPEND_SYSTEM.md`

无版本库时，以 agent.workspace 自身为边界。工具读取文件不会改变所有 agent 的活动目录；启动不会递归扫描子目录。应用适配器以各 agent.workspace 作为活动目录，额外活动目录可通过公开的结构化 `InstructionScope` 接口明确选择。新工作区只在第一次请求时发现自己的祖先链，随后使用冻结快照；已发现的全局规则沿用当前已发布版本

system顺序固定为：宿主协议 → 全局/项目规则 → role section → APPEND section，统一经PromptInstructions组装。task/acceptance/mail/history留在user/data中，规则文本不替代实时权限校验。Projection.workspace来自同次协调器Prepare的结构化工作区，不额外克隆Snapshot；恢复投影、精确expand/search、Historian和压缩取消共用原生上下文服务。每个Journal RequestRecord.instructions保存同次冻结的generation、SHA-256 digest及来源，完整system也进入已有RequestRecord，正文因此可能随会话落盘。诊断日志和默认来源视图不显示正文

显式 `/instructions-reload` 重新读取全部已发现作用域，全部成功后原子发布下一 generation。任一文件失败保留所有旧快照；新请求用新版，在途请求和旧 RequestRecord 不变。首次读取失败不发模型请求。没有后台 watcher；修改磁盘不会自动改变已有快照。修改 Provider/角色等配置仍需重启，不把指令重载宣传成整个组件图事务

每作用域8MiB总预算同时覆盖磁盘读取与冻结全局来源复制，包括最后追加的全局APPEND。首次准备新作用域超限返回`TooLarge`，不缓存候选；reload任一作用域超限保留所有已发布快照及其generation/digest，不截断正文

每个文件最多 2 MiB，每个作用域的全部指令最多 8 MiB；超限报错，不截断。只读常规 UTF-8 文件，允许 UTF-8 BOM；非法 UTF-8、不可表示的文件路径、FIFO/设备、越界符号链接和悬空链接均明确报错。新工作区来源缓存最多 128 个作用域，超出明确拒绝。文件系统边界是合作式检查，不声称能抵御恶意并发重写目录

## 查看来源

```sh
cargo run -p next-agents -- --config-sources
cargo run -p next-agents -- --instruction-sources
```

查询后退出，不启动模型、日志或 Journal。TUI 使用 `/config-sources`、`/instruction-sources` 和 `/instructions-reload`，结果显示在普通可滚动 Buffer 中

来源列出 loaded/missing/untrusted/shadowed、文件路径、相对路径基准、摘要与胜出键；指令还显示字节数与 generation。配置查询显示启动时已应用的配置，不输出值、API key 或文件正文；这些路径本身仍可能包含私人信息，分享前应审阅
