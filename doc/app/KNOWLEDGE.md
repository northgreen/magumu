# 项目知识与后台维护（2026）

应用把项目事实、note、primer与可检索原文保存到独立SQLite，不把知识库塞进业务Snapshot。会话原文仍以Journal为恢复依据

## 存储与权限

项目库位于系统state目录的`knowledge/<repository-digest>.sqlite3`。Git linked worktree使用同一common-dir身份；JJ工作区解析仓库指针。事实在同仓库共享，note保留工作树/会话作用域。更换配置文件位置不会改变项目库身份；`--memory`使用内存库，不读写已有项目知识库

`ctx_memory`、`ctx_note`、`ctx_search`、`ctx_reduce`、`ctx_expand`必须显式加入角色的`tools`白名单。写事实和note同时要求实时写权限；搜索预览、读取和分页恢复重新检查当前项目、agent、任务及来源授权。模型不能自行指定principal或通过伪造路径获得别的项目原文

事实支持write/update/archive/merge/get/read/list；
note支持write/update/get/read/list/dismiss。
检索覆盖项目条目和已持久化会话原文，排除当前可见消息；
结果携带稳定来源锚点，`ctx_expand`按原文分页，不用摘要重构内容。
撤权后不能继续取得预览或全文。源删除保留墓碑，重建索引不会复活被删除内容

`ctx_memory`和`ctx_note`的read/list/get只要求读取能力，修改action另行实时要求写权限。
省略sources时只绑定当前持久会话最后确认的来源；Note隔离包含持久会话代次，
数字ID复用不继承旧意图。其他连接提交的新事实无需重启reader；
共享事实的证据不自动授予原文全文权限

宿主用户入口调用`Client::context_tool(agent, ContextTool, arguments)`，
与上述模型工具共用同一Schema和知识权威，不建立第二数据库。
仍按角色白名单、写权限和当前任务（无当前任务时最新assigned已执行任务）检查。
无真实任务/Run时明确拒绝，不为读取或管理知识创建假任务。
显式检索可使用已授权的语义配置，读取/恢复/回收不会启动模型生成

内置reviewer及`roles/reviewer.json`示例默认允许知识检索、展开和读取事实/note，仍保持`write: false`；这些工具的修改action不会因此获得写权限

`ctx_reduce`只排队投影操作，原文确认持久化后才应用；回收不删除 Journal 或重放工具。刚恢复的证据受保护，不能把排队成功描述成已经节省输入token

`get`接受单个`id`或1..20个唯一`ids`，批量任一来源越权时不返回部分正文。
`read/list`接受`offset`和`limit`（1..100），返回`total`与`next_offset`；
`filter`按all/active/pending/ready/dismissed/archived筛选，不能和冲突的`state`混用。
可选`pattern`是最多4096字节的有界正文正则，先筛选再分页，不触发维护任务。
`archive/dismiss`可传`targets: [{id, revision}]`（1..50），每项必须提供预期修订；
任一CAS、类型或实时权限检查失败时全体回滚。普通`update`仍使用单项CAS，
Note条件使用结构化checker，不能把自由正文当作可执行条件

`ctx_expand`的`message`是稳定消息ID；`tag`为`"901"`、`"901:content"`或
`"901:call:0"`，分别恢复整条、正文、某个调用。`start/end`也是两端包含的稳定ID，
最多20消息，不能把屏幕ordinal代入；`verbose:false`只恢复正文。
每次共享最多8192字符，续页以稳定来源和字符偏移读取，完整消息保留调用输入/输出。
`ctx_reduce`的`drop:"901-905,908"`同样使用稳定ID，最多50个，先验证整批再排队

`ctx_search`接受`from/to`（有效的1970..9999年`YYYY-MM-DD`，包含UTC整日）与
`offset/limit`。消息日期为宿主接受原文时间，知识为首次发布时间，Git为提交时间；
旧历史未知日期不回填，在显式日期检索中不匹配。日期与类型/作用域/可见性都先于
候选截断；物化摘要和预算摘录不冒充当前全文可见。事实与档案共享分页偏移，
每类最多返回limit项；`next_offset`在任一类还有结果时提供。事实候选仍受词法/
向量各500条的资源上限约束，翻页不隐式扩大付费候选量

## 每工具投影保留策略

应用根配置接受`"tool_retention": {"fs.read": 2, "ctx_expand": 1}`。
该对象是精确工具名到最近保留调用数的映射，大小写敏感，不做前缀或通配匹配；
动态工具可在注册前配置。省略使用空表；`{}`与单项`0`均不增加对应工具的额外保护。
值必须是`0..1024`整数；`null`、布尔、负数、浮点数、字符串、嵌套对象、重复键、
空名称、首尾空白和控制字符名称均报配置错误。修改配置后重启生效

每次Prepare和Historian发布使用同一模型预算窗口与该映射重建投影。
在所有已同步原文中，按结果消息从新到旧选择每个工具最近的N次调用，
不按结果正文或供应商call ID匹配；身份来自稳定来源的owner/slot。
同名工具的不同slot分别计数，一次调用命中后保护整批owner及全部结果，
因此同批其他工具也会保留，实际保留数可能大于N。
最新工具批次、token窗口、system与刚恢复证据仍独立受保护，`0`不能关闭这些保护

受保护的pending操作保持pending；出现更多同名调用并离开保护窗口后，
原文持久化且允许重建时才变为applied。策略不撤销已经applied的回收，
恢复原文使用`ctx_expand`。保护量统计对重叠消息只计一次。
保留策略不扩大模型硬预算：长结果仍可生成有来源的预算预览，
无法装入输入时返回`ContextBudgetExceeded`；Journal原文始终不变

## 显式开启后台

省略根`knowledge`使用默认关闭。关闭时不创建后台维护任务或发送后台模型 HTTP；`/knowledge-status`显示开关、预留额度、实际usage及最近错误类型，不显示事实或原文正文

开启时提供完整严格对象，例如：

```json
{
  "knowledge": {
    "enabled": true,
    "jobs": {
      "verify": true,
      "deduplicate": true,
      "extract_primer": true,
      "evaluate_notes": true,
      "historian": true
    },
    "model": "provider/fast",
    "schedule_ms": 3600000,
    "lease_ms": 120000,
    "window_ms": 86400000,
    "max_request_tokens": 16384,
    "window_tokens": 131072,
    "window_money_micros": 2000000,
    "price_per_million_micros": 1000000
  }
}
```

启用付费job时，其有效路由必须引用已装配模型。`model`是缺省值；
`task_models.dreamer`及verify/deduplicate/extract_primer/historian可逐项覆盖。
所有付费任务均显式指定模型时，以及只启用evaluate_notes时，model可为空。
各项model/fallback/thinking字段与前台摘要的对应关系见
[摘要与维护模型](CONFIGURATION.md#摘要与维护模型)。fallback每次尝试独立预留，
重试前重查来源授权，取消、拒绝授权和额度耗尽会终止回退。

`jobs`各字段只接受bool，省略的字段为true；总开关仍默认关闭。
关闭单job后跳过其模型或条件HTTP，其他启用job照常执行。
此处报价仅为格式示例，须覆盖全部候选模型的实际最高计费单价。
schedule_ms、lease_ms、window_ms使用毫秒；token与微货币额度是独立上限。
未知字段、重复JSON键、无效时间窗、零token限额、未知报价配合货币限额均拒绝。
配置改变后重启生效

调度器启动后即检查任务，再按周期运行。每次请求前持久预留输入加输出的最坏额度，维护请求与前台共用宿主Model/Adapter及并发槽。响应必须包含实际usage；未知usage不发布结果。取消或崩溃时不退款。保守预留是预算控制值，供应商账单以实际 usage 为准；未知价格按实际计费处理。没有货币上限时可把两个货币字段设为null，仍受token窗口限制

后台只读不可变闭合前缀，不获得前台管理工具。Historian生成一至四层摘要，由协调器核对来源revision/digest/generation后提交投影；SQLite发布记录不等于投影已提交。持久publication身份防止重启后重复消费。去重、核实、过期和primer使用有证据的事务发布。关闭应用先撤销维护授权、取消请求并等待回收

免费条件检查与付费维护队列独立轮询，不预留模型额度。付费模型超时、协议失败或额度耗尽，不阻断该轮条件Ready发布及其他启用job；各job最近错误保存在知识状态的`jobs`中，整体最近错误仍保留首个失败。失败不自动重放写操作；Historian关闭时也不消费尚未交接的持久摘要

整体last_error保留最近一次失败周期的首个错误，不会被另一条成功checker周期清除；各job成功后仅清除自身last_error。无事实输入不发起Verify/ExtractPrimer，少于两条活动事实不发起Deduplicate。相同闭合来源已发布摘要时，多tick和完整重启都不重复请求Historian

## 显式语义检索与提交档案

根`retrieval`缺省为`embedding: null`、`rerank: null`、`git: null`、`conditions: []`，不会装配语义HTTP服务或发起任何语义请求。这些开关独立于`knowledge.enabled`；语义模型只在显式搜索时工作，维护默认关闭不等于禁止用户显式检索

完整格式见[本地配置示例](../../app/config.semantic.example.json)。每个模型明确填写`provider`、`endpoint`、`model`、`interface`、`dimensions`、`generation`、`timeout_ms`、`max_input_bytes`和窗口token/货币限额、报价。`endpoint`必须与所选Provider同origin；密钥只从该Provider的`api_key_env`读取，内联密钥、值记录和重定向跟随均不接受。示例仅面向用户自行启动的回环服务，不会自动下载或启动模型

内置`knowledge.semantic/v1`的embedding使用OpenAI embeddings HTTP格式：请求`model/input/dimensions/encoding_format`，响应`model/data[index,embedding]/usage.prompt_tokens`。rerank使用Jina式HTTP格式：请求`model/query/documents/return_documents`，响应`results[index]/usage.total_tokens`。不会调用Chat Completions冒充embedding或rerank；协议不匹配会明确报错。其他协议由自定义Lua/native组件提供相同版本化embed/rerank契约，`interface`选择其服务身份

语义索引覆盖已授权的事实、primer和当前会话note；每次最多补建100条缺失向量，已有向量复用。会话与Git原文继续使用本地FTS。索引按Provider、模型、维度、用户generation及组件Binding隔离；切换模型或实现不复用旧索引。正文修改、归档、源删除与撤权后旧内容不能输出或重新发送给排序器。组件替换期间旧响应拒绝；取消关闭真实HTTP连接。超时返回带operation/millis的`Timeout`，不伪装成空结果

请求发起前以`max_input_bytes`作为保守token上界，SQLite事务持久预留窗口token及微货币额度；`price_per_million_micros: 0`表示用户明确配置免费，未知报价不能隐含免费。语义模型复用宿主`max_per_model`槽，并与聊天共用Provider跨能力并发槽；实际usage单独记账并纳入知识状态。取消或未知usage不退款。语义/维护预算使用同一项目支出账本；embedding与rerank必须共用`window_ms/window_tokens/window_money_micros`，同时启用维护时也必须与`knowledge`一致，配置入口严格拒绝不一致；各模型报价仍可不同

`sources`类型、实时授权、note作用域及当前实际投影已可见的知识版本在候选截断前过滤，被排除来源不会发送给embedding/rerank。可见性来自配对工具结果的条目身份及完整revision，不按正文相似度猜测；条目更新或对应工具结果经`ctx_reduce`回收后可重新命中

`retrieval.git`接受`limit`（1..1000）、`before_unix_seconds`（截止UTC秒）与`timeout_ms`（1..60000）。应用以独立参数调用`git log`，最多读取4MiB，不执行shell。提交OID、正文SHA256和ProjectIdentity构成稳定来源；重复摄取去重，不写入Memory。`ctx_search`可传`sources: ["git_commit"]`，也支持`memory/note/primer/message`；命中返回明确kind/source，`ctx_expand`分页读取原始提交档案。Git linked worktree共享项目库；无Git HEAD或不受支持的JJ工作区在状态中返回`Unsupported`，不终止应用。遗忘墓碑优先于再次摄取

## Smart note条件组件

`ctx_note`的`condition`接受严格对象，例如：

```json
{"checker":"file_exists","arguments":{"path":"dist/release.json"}}
```

默认仅授予项目根内`file_exists`的`fs.metadata`。其他内置检查器必须在`retrieval.conditions`显式登记：`git_ref`需要`git.read`，arguments为`reference/oid`；`http_status`需要`http.head`，arguments为`url/status`且origin必须列入`http_origins`。HTTP 仅发 HEAD；跳转、聊天密钥和任意 shell 检查器均不提供

绑定使用`checker/interface/tools/http_origins/timeout_ms/interval_ms`；内置interface为`builtin`。外置interface选择实现`knowledge.condition/v1`同结构契约的Lua/native组件。组件只接收类型化condition及取消观察句柄，实际文件/仓库/网络工具仍须经组件清单显式授予，字符串tools不是权限令牌

返回`evidence: Option<String>`与绝对毫秒`next_check_ms`。证据成立才把note置Ready；未成立的下一检查时间和条件revision事务持久化，重启不会提前重复检查。调度继续使用租约、心跳、取消、超时和发布前revision/来源复核；旧条件响应不能使新条件Ready。不检查未来对话或模型主观判断

## 当前边界

应用默认使用本地FTS。跨项目用户画像与自动改文件未接入，两项能力各自需要明确授权；开启知识维护不授予这两种权限。本地Linux竞争采样不能替代其他操作系统的运行验收

SQLite删除不等于磁盘安全擦除，WAL与备份保留边界见[知识库指南](../../knowledge/README.md)。所有自动测试使用临时库和本地回环模型，不访问真实用户知识、密钥或付费服务
