# 配置与项目指令

应用采用无版本 JSONC。本文描述当前格式；配置、会话状态和缓存是三个独立目录

完整 `Config` 位于 `app/src/configuration/application.rs`，各领域类型提供唯一的
字段、默认值和 Schema 声明。Model/Provider 设置归 `model/src/settings/`，
角色、调度与上下文策略归 `orchestration/src/config/`，工具合同和默认规则归
`tools-provider/src/`，主题与平台剪贴板归 `tui/src/configuration/`。
app Catalog 挂载这些声明并聚合用户配置，专题文档继续使用当前 `doc/` 路径。

用户配置与 Keymap 接受 `//` 行注释、`/* ... */` 块注释及对象/数组的
尾随逗号，字符串内的注释符号保持原文。字段类型、重复键及 null 规则保持严格。
外部 HTTP、机器发布清单、Schema 产物、Journal 与 ABI 的 JSON 边界沿用严格 JSON

根`theme`字段支持严格的`theme/color_mode/overrides`结构，详细字段见[主题指南](../tui/THEMES.md)。分层时同名高亮assignment整体替换，其他对象仍递归合并；来源按`/theme/overrides/groups/组名`显示胜出文件，颜色与链接由展示装配一次完整编译

## 多线程执行预算

根字段 `execution` 由宿主统一声明，修改后重启生效。例如：

```jsonc
{
  "execution": {
    "workers": 2,
    "cpu_concurrency": 2,
    "queue_capacity": 64,
    "max_waiters": 64,
    "max_payload_bytes": 16777216
  }
}
```

先按工作负载选择线程预算，再用小规模任务检查响应与等待状态；修改后
重启应用。`workers` 是共享业务工作线程数，多个 Agent 按身份复用固定域，
同一 Agent 的后续 Run 保持域亲和。Agent 数量由原调度设置控制。
`cpu_concurrency` 是全应用纯计算的并发上限，独立于 worker 数量。

| 字段 | 省略时默认值 | 合法范围 |
|---|---|---|
| `workers` | 可用逻辑 CPU 数限制在 1..4 | 1..64 |
| `cpu_concurrency` | 可用逻辑 CPU 数限制在 1..4 | 1..64 |
| `queue_capacity` | 64 | 1..65536 |
| `max_waiters` | 64 | 1..65536 |
| `max_payload_bytes` | 16777216（16MiB） | 1..67108864（64MiB） |

字段均为正整数。配置只接受表中五个字段，重复键、未知字段、非法类型、
`null`、零和超限值在启动前拒绝；Schema 与启动校验共用宿主字段声明。

`queue_capacity` 和 `max_payload_bytes` 分别限制每个 worker 的排队项数与
输入字节；命令取出时归还排队预算。`max_waiters` 限制等待准入的调用数。
执行中的异步任务继续受原有 Run、Provider 和工具并发限制。入口饱和时
等待名额；等待者达到上限返回 `Busy`，单次输入超过预算返回
`PayloadTooLarge`，入口关闭返回 `Closed`，撤权保留 `CapabilityRevoked`。

纯计算池使用同组项数、字节和等待者预算，由全应用共享；文件扫描、图片
处理与 Markdown 围栏提取共同竞争 CPU 许可。图片输入上限仍为 8MiB，
来源说明最多 1024 字节，计算入口按图片实际字节加来源字节计费。
增大 worker 数量保留 Provider 全局配额，CPU 并发上限也保持独立。

主界面、Buffer、Frame 与业务状态协调仍在主域，worker 只承担已划分的
执行路径。Mermaid 保留独立进程及硬限制，原生/Lua 保留既有线程隔离。
取消已接受计算的等待只结束观察，闭包继续执行至结束；计算池采用协作
边界，无法抢占正在执行的任意代码。

业务线程与主界面共享应用身份、权限与生命周期。关闭先停止业务并清理
所有权树、core 与主执行器，再排空计算、等待 worker 退出及 TLS 析构，
最后释放代码保活 guard。清理故障保留原错误。存活对象固定在创建域，
运行期换域须重建或替换组件；开发步骤见
[固定工作域装配](../compat/PORTABLE.md#固定工作域装配)。

## 模型循环次数

根字段`max_steps`设置每个Run的模型循环次数，省略默认32，
正整数指定有限次数，`null`表示无限。例如：

```json
{"max_steps": null}
```

修改后重启生效。无限模式仍响应用户停止和取消。
新显式任务的默认请求预算随此配置冻结；显式指定的任务预算继续生效，
已有任务沿用持久预算。子任务省略或`null`继承父上限，正整数只能收紧。

## Token估算

请求预算默认使用固定公式：ASCII字符数除以4、中文UTF-8字节数除以4.5、
其余Unicode标量数乘以1.5，累计后向上取整，每条消息另计3个token。
系统提示、实际发送的工具定义、调用参数和结果计入文本，图片另计模态预算。

成功请求报告的实际输入usage用于校准后续估算。首个有效比例直接采用，
之后按80%旧比例和20%新比例平滑；缓存读取与写入已包含在实际输入中。
校准状态随模型服务代次隔离，工具及模态变化分别处理；兼容前缀沿用实际
输入，只估算新增部分。缺少有效usage时继续使用固定公式。

恢复旧会话时按当前可见投影重算预算，历史请求的估算、实际用量和原文
保持原值；运行期校准重启后重新学习。估算值用于后续准入与压缩判断，
供应商实际usage仍是用量事实。本地tokenizer和官方计数接口未接入此路径。

## 系统目录

| 平台 | 配置 | 状态 | 缓存 |
|---|---|---|---|
| Linux/其他 Unix | `$XDG_CONFIG_HOME/magumu`，默认 `~/.config/magumu` | `$XDG_STATE_HOME/magumu`，默认 `~/.local/state/magumu` | `$XDG_CACHE_HOME/magumu`，默认 `~/.cache/magumu` |
| macOS | `~/Library/Application Support/magumu` | 配置目录的 `state/` | `~/Library/Caches/magumu` |
| Windows | Known Folder API 返回的 Roaming AppData 下 `magumu` | Local AppData 下 `magumu/state` | Local AppData 下 `magumu/cache` |

空 XDG 变量等同未设置；相对路径会明确报错。新建 Unix 目录使用 0700，不修改已有目录权限。Windows 使用系统当前用户目录和继承 ACL，不宣称 Unix mode 可替代 Windows ACL

发现默认路径将跳过旧状态或配置时会终止启动并提示显式迁移。
运行 `magumu migrate --dry-run` 预览，确认后用 `--apply` 备份、校验并复制；
原件保留，已有目标拒绝覆盖。项目目录另用 `--project PATH` 明确选择。
详细步骤见[旧数据迁移](MIGRATION.md)。通过 `--journal /旧路径/会话.jsonl`
仍可明确打开旧会话。`--memory` 只关闭会话持久化；完全不落盘还需 `--no-log`

## 选择配置

自动模式按以下顺序加载：

1. 内置离线默认值
2. 配置目录的 `config.jsonc` 或 `config.json`
3. 明确批准的项目根下 `.magumu/config.jsonc` 或 `.magumu/config.json`
4. 本次 CLI 选项：工作区、Journal、日志和按键等

项目来源在装配前接受信任审查，可选择“仅本次”“记住当前worktree”或
“保持受限”。批准绑定当前工作树、目录身份及来源摘要；Git linked worktree与
jj workspace各有独立边界。来源新增、修改、删除或目录身份变化均需重新审查。
受限状态跳过项目来源，项目JSON与AGENTS文件本身没有授予信任的权限。

`--trust-project`显式批准本次项目来源；`--review-project`要求重新审查；
`--restrict-project`撤销当前工作树的持久批准并保持受限，
与`--trust-project`互斥。界面持续显示信任状态；运行期间检测到来源变化或
持久批准撤销后，应用沿受管关闭链安全退出，重启后重新审查。
来源审查包括项目配置、指令及其可执行引用；凭据命令与LSP等执行能力须来自
用户明确批准的来源。记忆批准保存在用户状态目录，其他工作树保持原批准状态。

`--config FILE` 优先于 `MAGUMU_CONFIG`。任一显式选择存在时，它是唯一外部配置文件，不混入自动全局/项目配置。显式文件不存在或损坏直接失败；自动文件缺失可跳过，存在但损坏同样失败

自动模式每层只选择一个候选；同目录同时出现 `config.jsonc` 与
`config.json` 会明确报歧义。显式 `--config` 可以直接选择其中一个。
两个扩展名使用同一 JSONC 解析边界，文件名扩展本身没有字段语义

Keymap 自动选择平台配置目录的 `keys.jsonc` 或 `keys.json`，双文件同样报歧义。
显式 `--keys FILE` 优先；自动来源缺失采用内置键位，现存损坏文件及显式文件
缺失均使启动失败。项目目录没有隐式 Keymap 入口；项目文件须由可信用户用
`--keys` 明确选择。相对 `--keys` 与 `--config` 路径均按启动目录解释

对象递归合并，数组整体替换。例如后层 `roles` 会替换前层全部角色，`tools: []` 明确清空工具；`roles: []` 则违反至少一个角色的约束。省略表示继承；null 只允许在明确可空的字段，例如 `timeouts.read_idle_ms: null` 表示无限等待，不表示继承或删除

全部 JSON 对象（包括开放 `options`）拒绝重复键。固定结构拒绝未知字段；开放 options/parameters 的键由对应 Adapter/Backend 解释。每层先做结构与版本校验，不允许后续覆盖掩盖未知字段或非法 null。最终执行角色、Provider、模型、工具白名单和预算等跨字段校验

文本及 Schema 错误包含文件路径、JSON Pointer、原始行列与明确原因。
行列从 1 起算，列按 Unicode 标量计数；字节偏移按 UTF-8 计数。
CRLF 作为一次换行，注释和尾随逗号计入原始位置。编辑器 LSP 的列按
UTF-16 计数，因此含补充平面字符的列值应按各自单位解读

每份文件的 `components[].path` 与 `roles[].system_prompt_file` 先按该来源文件目录解析，再参与合并。CLI 相对路径仍相对启动目录，不因 `--workspace` 改变。自动来源的符号链接不能逃逸已批准根；提示词也受该根限制

`roles[].tools` 与 `roles[].capabilities` 选择能力，独立的
`roles[].permissions`使用统一字段规则数组，省略沿角色继承，显式`[]`清空，
`null`拒绝；同Rule.id覆盖对应规则。
作用域为 agent → workspace → role → user 根 permissions → tool 默认，
同范围拒绝优先。write/execute/manage 和 confirm_write 保留能力边界及默认确认。
父角色与 Task.ceiling 逐域求交，角色更新在原权限修订上实时生效。
完整角色示例、字段和正则规则见 [权限说明](../agent/PERMISSIONS.md)。
配置 Schema 从 Role 同一声明导出默认值与 permissions 示例，嵌套未知字段严格拒绝

省略 `components[].backend_version` 时，宿主从同一配置中明确的 Backend
发布身份或 `requires` 引用唯一解析消费方 major；多个候选明确报歧义。
Backend/Adapter 目标的版本仍属于生产者协议身份，默认值来自对应工厂合同；
Provider 的 Adapter 引用则按实际发布服务唯一解析，用户无需重复填写 major

`/component load` 的独立清单同样可以省略消费方 `backend_version`：
先采用明确的 `requires` 引用，再从当前实际发布的同名 Backend 唯一解析。
缺失返回 `UnknownBackend`，多 major 返回明确配置歧义，均保持原组件状态

```sh
cargo run -p magumu -- --config dist/config.example.json
cargo run -p magumu -- --trust-project --memory
cargo run -p magumu -- --memory --no-log
```

无模型时仍可打开配置引导；生成操作返回 `NoAvailableModel`，不会产生模拟回答。
模型目录操作见[模型目录](MODELS.md)，字段导出见[Schema与编辑器文档](#schema与编辑器文档)

## Provider凭据来源

Provider的`api_key_env`与`api_key`互斥。前者为环境变量名，后者支持直接字符串
或`{"argv":["credential-helper","token"],"timeout_ms":10000}`。
两字段均省略或为null允许匿名HTTP。命令对象拒绝未知字段；argv为1..128项，
首项程序名须含非空白字符，所有参数排除NUL。timeout_ms接受1..300000整数毫秒，
省略默认10000；stdout原始输出最多16KiB，移除末尾CR/LF后须为非空可见ASCII。
直接字符串同样按1..16384字节可见ASCII校验。

首次真实HTTP请求才读取环境变量或执行命令，启动、计数与配置查询保持纯检查。
同Provider名称、连接地址和完整来源声明在进程内跨生成、语义与发现共享成功值，
环境值成功后也冻结。运行期缓存仅驻留内存，重启后下一次真实请求重新获取；
直接字符串本身属于用户提供的源配置。

凭据命令拥有应用进程权限，须由用户明确批准可信配置来源；项目来源仍须
`--trust-project`授权。argv按独立参数传递，隐式shell展开关闭。
秘密表256项/1MiB、来源表256项/2MiB，满额返回`Credential(RegistryFull)`
并保留旧值以保护迟到日志，已有来源仍可复用；长期运行达到上限须重启。
完整错误分类、取消回收和脱敏边界见[Provider说明](PROVIDERS.md#凭据来源与首次请求)，
完整配置见[凭据示例](../../app/config.credentials.example.json)。

## 默认角色与内置提示词

### 根角色与继承

`Object`是内置基础根的保留名称，提供协调、历史/目录检索、上下文及资源工具。
用户角色省略`extends`时继承Object，也可指定已声明父角色。
`mode`默认`merge`：工具和能力组按名称合成，权限按`Rule.id`替换同项，
其余声明保留。`mode: "replace"`从空白能力开始构建完整角色。
显式`false`关闭对应布尔能力，显式空数组清空对应集合，省略字段继续继承；
未知字段及显式null拒绝。`disabled_tools`与`disabled_capabilities`
在最终展开后移除工具及整组工具，组失活时仍保留排除约束。
父Run和全局ceiling继续收紧实际权限。

```json
{"roles":[
  {"name":"reader","mode":"replace","tools":["fs.read"],"execute":false},
  {"name":"reviewer","extends":"reader","write":false,"tools":["fs.list"]}
]}
```

角色最多256个、继承最多16层；循环、缺父级与保留名称冲突在配置边界拒绝。
根配置分层仍以整个roles数组替换上一层，角色图随后按上述规则解析。
保存保留RawRole稀疏声明与来源链。程序化直接修改`AgentSettings.roles`后，
调用`sync_role_declarations()`立即重算后代；修改后的有效角色转为replace声明，
其余角色保留原稀疏来源。

运行期`UpdateRole`按声明图重算后代，子级同项覆盖保留，角色顺序维持原值；
权限刷新失败时整组回滚。提示词更新只覆盖提示词来源，其他继承关系保留。
角色提示词修改先更新配置，已发布的系统提示词正文保持；手动执行
`/inspect instructions reload`成功后，当前角色与项目指令一起发布新快照。
新应用实例启动时按当前配置初始化，UTC日期在该应用生命周期内固定到天。
后续工具调用读取当前有效权限，继续受全局及父Run上限约束。

### 默认选择

`default_role`引用`roles[].name`的精确名称，例如`"default_role": "reviewer"`。
省略或显式`null`时沿用`roles`首项。未知名称、空字符串和类型错误在启动前
拒绝；名称存在性的校验基于分层后的完整角色数组。

默认选择用于无历史时创建的`Builder`及普通命令`/agent 名称`。
完整语法为`/agent 名称 [角色] [模型] [工作区]`，位置参数从左到右填写。
省略角色采用启动配置冻结的默认角色，省略模型走原有`default_model`选择器，
省略工作区沿用当前 agent 的工作区；尚无 agent 时采用进程工作目录。
历史恢复保留每个agent的角色，默认角色变更对已有agent及在途Run无影响。
角色、模型和摘要路由分别配置；默认选择沿用角色原权限和工具白名单。

内置`implementer`和`reviewer`的中文提示词分别来自
`orchestration/prompts/implementer.md`与`orchestration/prompts/reviewer.md`，用`include_str!`
编译到应用内。安装后的程序无需源码目录；模板为固定UTF-8文本，无变量展开
及代码执行。它们说明先检查、依据证据验证、外部内容作为数据、只读边界和
资源使用原则，具体可用工具仍以请求Schema及实时角色权限为准。

用户角色的`system_prompt`与`system_prompt_file`保持原覆盖语义：角色数组
整体替换，内联与文件二选一；相对文件路径按配置来源解析，读取失败明确报错。
完整生效system可在`/inspect context`及请求记录中检视；配置来源命令显示
`/roles`及`/default_role`的来源。固定模板内容保持稳定缓存前缀，宿主协议、
项目规则、角色、APPEND与技能目录仍按现有层次装配。

## 可选终端、LSP与只读支线

`terminal`显式启用受管交互终端，默认关闭：

```json
{"terminal":{"enabled":true,"argv":["/bin/sh"],"scrollback":1000,"max_sessions":4}}
```

`argv`为程序及独立参数，省略时使用SHELL或`/bin/sh`；scrollback默认2000、
最多10000行，max_sessions默认4、范围1..16。启用即授予本地进程执行能力，来源须可信。
Alt+t打开，Ctrl+]（旧终端事件也可能为Ctrl+5）释放输入捕获，Alt+Enter重新捕获，
释放捕获后Alt+Delete结束进程。终端内Ctrl+c发送给内部程序，默认Ctrl+d
继续退出宿主；最后一个视图引用关闭或组件
退役时等待会话回收。快捷键与输入边界见[按键指南](../tui/KEYMAP.md)。

`lsp.servers`为空时保持零工具、零服务器进程；按需启动显式服务器：

```json
{"lsp":{"servers":[{"name":"c","workspace":"/absolute/project",
  "language":"c","program":"/usr/bin/clangd","args":[],"timeout_ms":10000}]}}
```

workspace为绝对根，调用时精确核对规范根；服务器程序来自可信配置。
项目保持受限时暂缓LSP装配，其他已授权功能继续使用；原配置保留，
重新启动并批准项目后恢复按需启动路径。
角色须选择`lsp.diagnostics`、`lsp.definition`、`lsp.references`、`lsp.hover`、
`lsp.symbols`中的工具，并具备相应Execute权限。参数server/path必填，
definition/references/hover另需零基UTF-16的line/character。
工具以落盘UTF-8文件为准，按调用同步didOpen/didChange，结果含版本与SHA-256；
返回位置再次核对工作区，完成时重验磁盘摘要。优先pull诊断，否则等待同版本push；
缺版本及旧版本push被丢弃。取消/超时经core作用域退役并回收连接，后续可重建。

根`btw`为`{"enabled":true}`时允许显式`/btw`，默认true；设为false后创建返回
`ToolUnavailable`，保持零支线请求。它由core协调器承载，配置修改需重启；
启用本身只开放入口，支线由用户显式创建。生命周期与只读约束见
[运行控制](RUN_CONTROL.md#btw只读支线)。

## 摘要与维护模型

根字段`summary`控制前台自动压缩，`historian`控制显式`/compress`分层摘要。
两者省略时沿用当前agent模型，设置`model`后只影响对应摘要调用。
模型使用已装配的精确别名，缺项明确报错，没有隐式付费模型选择。
以下为路由片段，`local/*`需要由用户自己的Provider或组件实际提供：

```json
{
  "summary": {
    "model": "local/summary",
    "fallback": ["local/backup"],
    "thinking": "low"
  },
  "historian": {
    "model": "local/historian",
    "fallback": [],
    "thinking": "medium"
  }
}
```

`model: null`继承用途默认模型，`thinking: null`保留模型parameters；
thinking严格接受`off/minimal/low/medium/high`。Chat编码为reasoning_effort，
Responses只覆盖reasoning.effort，保留reasoning的其他选项。
是否支持这些强度仍由实际端点判断，未知值在配置边缘拒绝。

`fallback`至多四项，按显式顺序尝试；空数组关闭回退，省略或null继承默认链。
前台summary与显式historian的默认链为空。仅生成失败触发前台回退，
取消、授权、预算及协议错误直接结束当前摘要尝试，HTTP 401/403保留原错误。
根字段`compression_timeout_ms`控制前台自动压缩每个候选的等待时限：
省略为30000毫秒，正整数指定毫秒数，`null`表示一直等待。
配置拒绝0、负数、非整数、字符串以及平台无法表示的时限；修改后重启生效。
例如`"compression_timeout_ms": 120000`等待两分钟，
`"compression_timeout_ms": null`关闭压缩候选时限。
Provider的`timeouts`各阶段时限仍独立生效；用户取消仍会终止等待并排空真实调用。
有限时限到达后只取消该候选，排空后按生成失败进入回退，实际收尾可能超过时限。
显式Historian沿用自身等待机制。
所有候选生成失败时保留首个错误。自动压缩失败后，原投影仍在预算内则继续
正常回复并记录具体错误；硬预算超限保持失败，原始消息始终保留在Journal。
显式Historian只在完整层组成功并通过revision/generation复核后发布。

后台按`knowledge.task_models`选择：

- `dreamer`：维护默认路由，继承`knowledge.model`
- `verify`、`deduplicate`、`extract_primer`、`historian`：逐任务覆盖
- 每项使用相同的model/fallback/thinking结构；缺省字段继承dreamer，
  显式`fallback: []`清空继承链
- 免费外部条件检查evaluate_notes没有模型路由

`knowledge.enabled`默认false。配置模型与路由本身没有后台请求，启用后仍受
`knowledge.jobs`逐项控制。本文没有读取或推测Magic Context的私有配置。
前台自动压缩与显式压缩由当前交互触发，费用走所选模型与共享Provider配额；
后台额外受持久的token/微货币窗口准入约束，每个fallback尝试分别预留，
失败与取消沿用已预留额度，避免重试绕过费用限制。
启用货币限额时，price_per_million_micros须覆盖全部候选模型的最高报价。
所有请求继续经过core与共享模型/Provider槽，任务覆盖没有工具或管理授权。

## 指令文件与请求快照

指令名固定为 `AGENTS.md`，不隐式回退到 AGENT.md 或 CLAUDE.md

- 全局：配置目录的 `AGENTS.md`
- 项目：当前 agent.workspace 所在工作树根，到明确活动目录的祖先链，每层 `AGENTS.md` 浅到深累加
- APPEND：可信项目根 `.magumu/APPEND_SYSTEM.md` 优先；缺失或项目未批准时，回退配置目录的 `APPEND_SYSTEM.md`

无版本库时，以 agent.workspace 自身为边界。工具读取文件不会改变所有 agent 的活动目录；启动不会递归扫描子目录。应用适配器以各 agent.workspace 作为活动目录，额外活动目录可通过公开的结构化 `InstructionScope` 接口明确选择。新工作区只在第一次请求时发现自己的祖先链，随后使用冻结快照；已发现的全局规则沿用当前已发布版本

system顺序固定为：宿主协议 → 模型专属层 → 全局/项目规则 → role section → APPEND section，统一经PromptInstructions组装。task/acceptance/mail/history留在user/data中，规则文本不替代实时权限校验。Projection.workspace来自同次协调器Prepare的结构化工作区，不额外克隆Snapshot；恢复投影、精确expand/search、Historian和压缩取消共用原生上下文服务。每个Journal RequestRecord.instructions保存同次冻结的generation、SHA-256 digest及来源，完整system也进入已有RequestRecord，正文因此可能随会话落盘。诊断日志和默认来源视图不显示正文

模型层按实际远端ID精确选择，支持标准全局及可信项目model-prompts目录和模型声明的prompt_file覆盖。时间、工作区、工具描述指南、有效语言、model及Provider信息由统一模板写入尾部实时数据段。文件名编码、优先级、空值、来源路径与语言快照合同见[运行时提示词与模型层](MODEL_PROMPTS.md)

显式 `/inspect instructions reload` 重新读取全部已发现作用域，全部成功后原子发布下一 generation。任一文件失败保留所有旧快照；新请求用新版，在途请求和旧 RequestRecord 不变。首次读取失败不发模型请求。没有后台 watcher；修改磁盘不会自动改变已有快照。修改 Provider/角色等配置仍需重启，不把指令重载宣传成整个组件图事务

每作用域8MiB总预算同时覆盖磁盘读取与冻结全局来源复制，包括最后追加的全局APPEND。首次准备新作用域超限返回`TooLarge`，不缓存候选；reload任一作用域超限保留所有已发布快照及其generation/digest，不截断正文

每个文件最多 2 MiB，每个作用域的全部指令最多 8 MiB；超限报错，不截断。只读常规 UTF-8 文件，允许 UTF-8 BOM；非法 UTF-8、不可表示的文件路径、FIFO/设备、越界符号链接和悬空链接均明确报错。新工作区来源缓存最多 128 个作用域，超出明确拒绝。文件系统边界是合作式检查，不声称能抵御恶意并发重写目录

## 查看来源

```sh
cargo run -p magumu -- --config-sources
cargo run -p magumu -- --instruction-sources
```

查询后退出，不启动模型、日志或 Journal。TUI 使用 `/config-sources`、`/inspect instructions` 和 `/inspect instructions reload`；指令页按全局/项目/APPEND分组展示状态、路径、字节和摘要，普通检视只读取冻结清单，reload会重新读取并发布后续请求指令

来源列出 loaded/missing/untrusted/shadowed、文件路径、相对路径基准、摘要与胜出键；指令还显示字节数与 generation。配置查询显示启动时已应用的配置，不输出值、API key 或文件正文；这些路径本身仍可能包含私人信息，分享前应审阅

## Schema与编辑器文档

配置Schema同时包含字段类型、约束和中文说明。工具在业务启动之前执行，
不会创建agent、Task、Run或知识维护任务。

```sh
magumu config schema --out config.schema.json
magumu config docs --out configuration-reference
magumu config check --config app/config.example.json
magumu config schema --component agent --out agent.schema.json
magumu config schema --config app/config.example.json --out selected.schema.json
magumu config schema --component keymap --out keymap.schema.json
magumu config check --component keymap --config app/keys.example.json
magumu config schema --component startup --out startup.schema.json
```

schema和docs省略--out时输出到标准输出；文档目录中的文件为configuration.md。
输出采用原子替换，写入失败不使用半份文件覆盖上一个有效结果。
check失败返回非零状态，不进入TUI。

check、schema与docs均为离线静态操作，环境凭据缺失仍可校验和导出。
`api_key_env`格式由Provider字段声明校验，目录与计数保持离线。
凭据在实际HTTP请求时获取；失败返回明确的`Credential`分类，UI继续可用。
命令来源修复后可重试，环境变量及成功缓存的进程边界见
[Provider指南](PROVIDERS.md#凭据来源与首次请求)。

配置文件根部可以添加本地关联：

```json
{
  "$schema": "./config.schema.json"
}
```

这里只展示关联字段，不是完整可运行配置，其余字段参考 app/config.example.json。
也可以用编辑器的关联设置：

```json
{
  "files.associations": {
    "**/magumu/config.json": "jsonc",
    "**/magumu/config.jsonc": "jsonc",
    "**/.magumu/config.json": "jsonc",
    "**/.magumu/config.jsonc": "jsonc",
    "**/magumu/keys.json": "jsonc",
    "**/magumu/keys.jsonc": "jsonc"
  },
  "json.schemas": [
    {
      "fileMatch": ["**/magumu/config.json*", "**/.magumu/config.json*"],
      "url": "./config.schema.json"
    },
    {
      "fileMatch": ["**/magumu/keys.json*"],
      "url": "./keymap.schema.json"
    }
  ]
}
```

自定义文件名可通过 `$schema` 和编辑器语言模式 `jsonc` 明确关联。
JSONLS据Schema显示属性补全、悬浮说明、默认值提示和静态诊断。

$schema仅是编辑器元数据，运行时不会访问该URI或据此加载代码。
Schema 导出只包含声明，不将实例值或环境变量值填入文档。
默认导出内置集合；--config 只明确选择要发现的组件集合，并校验选定配置。
角色、Provider、调度与检索声明归 agent；theme、knowledge、skills 各自独立。
`skills.paths` 以声明文件目录解析，严格字段、读取预算、信任与两种 slash
入口见 [Skills 使用说明](SKILLS.md)。系统稳定前缀只追加技能元数据，
正文在显式使用或现有角色允许的文件读取后进入用户/工具历史。
keymap 是 TUI 的独立严格无版本文件；startup 是 CLI 日志/Journal 设置投影，
可用 config check --component startup --config FILE 检查，不是新增的启动文件入口。
内置启动设置通过受管 Reader 读取，再投影到已有启动 DTO。

相对路径仍按配置字段的来源文件解释，不按Schema文件位置解释。
Schema中的default是注解，实际默认行为来自配置类型，显式null不被通用默认替换。
业务状态、权限、服务可用性和可信路径检查仍由运行时执行。
Schema采用明确的Draft-07配置档，本地包包含全部引用，不依赖远程Schema。

## 组件自己的设置与发布物

组件清单可以包含 settings 对象。其字段完全由组件发布，不需要向中央 Config
添加字段；其他未知清单字段仍拒绝。相对代码路径仍按清单或配置来源解析。

```json
{
  "name": "greeting",
  "backend": "lua",
  "backend_version": 2,
  "path": "./greeting.lua",
  "target": {"kind": "service", "interface": "example.greeting/v1"},
  "settings": {"greeting": "你好"}
}
```

发布者在代码完整路径后追加 .config.json，随 Rust/Lua/FFI 产物一起部署。
例如 greeting.lua.config.json；实例文件不重复填写 Schema。
发布物严格接受 version、backend、interface、source_sha256、schema，
以及仅 Backend 可用的 backend_options_schema。
Adapter可成对提供adapter_options_schema和model_parameters_schema，
同一份Schema用于离线字段文档与运行时校验，必须与实际describe完全一致。
source_sha256 是代码原始字节的
SHA-256；backend 和 interface 必须匹配候选声明。

```json
{
  "version": 1,
  "backend": "lua",
  "interface": "example.greeting/v1",
  "source_sha256": "填写发布代码的64位SHA-256摘要",
  "schema": {
    "$schema": "http://json-schema.org/draft-07/schema#",
    "description": "问候组件的设置；修改随组件重载生效。",
    "type": "object",
    "additionalProperties": false,
    "required": ["greeting"],
    "properties": {
      "greeting": {"type": "string", "description": "实际返回的问候文字。"}
    }
  }
}
```

发现只读取发布物与代码摘要，不调用 initialize、模型或后台任务。
原生代码真正加载/构造时仍是可信代码执行边界，不是沙箱。
代码变更必须同步更新发布物摘要；无效 Schema、缺说明、错误实例值在激活前拒绝。
未提供 settings 时按空对象校验；缺必填设置仍失败。

每个实例只获得 configuration Binder 能力，不获得 configuration.control。
Lua 可用 ctx:capability('configuration'):activate() 得到 Reader，再用
reader:read().value 取得自己的设置；Rust/FFI 使用同一结构化 Binder/Reader 协议。
读取不需要配置段名称；子图只能委托已获授的同一能力。
旧 Reader 固定旧实例和修订，不会因为同名替换读到新实例值。

Backend 的 backend_options_schema 描述其语言实例 backend_options，按语言名和
协议 major 绑定；不与业务 settings 混用。非空选项必须有对应 Backend 的发布声明。
空对象的实际默认处理及底层资源限制仍由 Backend 执行。

```sh
magumu config schema --config config.json --out selected.schema.json
magumu config schema --config config.json --component component.greeting
magumu config docs --config config.json --component component.greeting
magumu config check --config config.json
```

完整包按组件隔离 definitions，同名定义不覆盖。集合或发布物变化后应重新导出。
导出不会把实例 settings 写入 Schema、参考或日志。
组件重载沿用已有候选预检/切换入口；其他文件配置仍需重启，
不承诺任意设置的 live 更新。权限、跨字段约束和服务可用性仍有具名运行时检查。
配置目录与业务发现共享core发布屏障：初始化中的声明仅本候选批次可见，
公共目录在成功cutover时才公开；失败保留旧声明、Reader及实例。
Rust和原生FFI还会在加载前核对冻结代码映像摘要，拒绝与发布物不匹配的字节。

文件层合成使用Schema结构：普通对象逐键合成，数组、标量、null和
oneOf/anyOf选择值整体替换。高亮style换成link因而不会残留旧字段。主题组路径由展示装配决定。

`app/package.sh`及`app/package.ps1`同时导出并安装schema/与reference/。
打包在复制产物前完成文档生成，失败不安装半份Schema。
# 指令文档格式

`documents: {"optional_formats": true}`由文档Reader所有者Schema校验，
官方发布物包含可选格式组件及其离线依赖。设为`false`只启用内置格式。
可选元数据写法见`document-formats/README.md`；来源仅向Reader传递已授权文本，
所有Reader初始化错误、来源失败及查询出口统一进入原Application关闭路径。

`AGENTS`及`APPEND_SYSTEM`支持`md/markdown/mdown/mkdn/org`扩展名，
预设目录也识别这些格式。正文保持原文；Org技能和预设使用文档顶部关键字
声明`NAME`、`DESCRIPTION`及属性。相同目录的同一指令入口出现多个格式时
返回`AmbiguousFormat`，重载保留全部旧快照。来源信任和字节预算沿原规则。
