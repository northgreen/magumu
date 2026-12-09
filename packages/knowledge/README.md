# 独立项目知识与维护

`magumu_knowledge` 提供独立SQLite知识库、实时授权检索，以及显式启用的Historian/Dreamer任务协议。不会自动打开项目历史、启动模型、读取用户配置或向每次Snapshot追加知识

## 使用边界

宿主为已登记的仓库分配`ProjectIdentity { repository, scope }`，同一repository/scope的多个agent、会话或worktree可打开同一数据库。目录不代表授权；不同身份打开同一个库会收到`Denied`。需要隔离的项目或worktree使用不同scope和数据库

数据库路径由宿主选择，应位于当前用户私有state目录并由宿主设置目录/文件权限或Windows ACL。本库不会擅自修改已有目录权限，也不提供文件系统安全沙箱

每条知识必须携带`SourceRef`：项目、会话、消息、部分/调用、来源revision和digest。原始正文仍由Journal/来源组件持有，知识库和索引不能替代它。宿主注入`SourceAuthority`，必须根据可信principal检查当前授权、来源是否仍存在、revision/digest是否仍有效；不能实现成“路径在项目下就允许”

`KnowledgeService`通过`derive(Component)`安装，提供`agent.knowledge/v1`的`ctx_memory`、`ctx_note`、`ctx_search`。参数、返回值和显式错误均为ComponentValue，内部不以JSON字符串分派业务。数据库payload和用户配置使用JSON

`KnowledgeServiceInputs.principal`是宿主固定的能力身份，不接收模型提交的身份。服务只能经匹配该principal的受限目录授予调用者；不同角色/会话需要不同主体的门面或替换后的动态服务身份。来源授权器负责区分同项目不同任务的读取权。Note的session字段标明意图作用域，不单独授予权限

## 事实、意图和primer

- Memory支持write/update/archive/merge/get，五类为ProjectRules、Architecture、Constraints、ConfigValues、Naming
- 修改使用预期revision做CAS；保留逐修订正文和来源。合并原子创建新事实并将原事实标为Superseded，保留全部原始证据依赖
- Verification独立记录Unverified、Verified证据、Stale原因；内容更新会恢复Unverified并删除旧向量
- Note支持active/pending/ready/dismissed。带外部condition的意图从pending开始；修改会重新进入pending；普通意图从active开始
- Primer为带question和来源锚点的可复用答案。知识不会自动注入提示词

模型工具接口只开放对应操作；底层`KnowledgeStore`和维护控制API属于可信宿主，不直接交给模型

## 检索与删除

默认只运行离线SQLite FTS5：unicode61词匹配、trigram中文子串，以及稳定数字ID。小于三个字符的短字面量使用有界候选扫描；索引不是原文权威。`visible`过滤当前已见知识。每条命中及rerank返回前都重新授权，无权结果不会先返回preview

可显式注入`Embedding`和`Reranker`。没有注入时没有embedding/rerank请求、下载或模型依赖。向量隔离model/dimensions/generation，必须有限、非零、维度一致；正文或状态变化同步失效旧向量。FTS与语义排名使用倒数排名融合。Reranker只接收已授权候选

应用生产入口和可运行配置见[项目知识指南](../../doc/dev/app/KNOWLEDGE.org)。`search_vector_async`将至多64行、2MiB编码的向量页复制到计算线程，LocalSet在页间让出执行；最多保留500项分数，不把整个向量索引常驻内存。最终再次核对正文revision和授权；同步`search`保留给离线小规模调用。正文候选先排序再逐项授权读取，不加载全部500个FTS候选

可信宿主可显式调用`storage_metrics`采样当前连接的SQLite缓存、schema和语句实际字节，以及数据库已分配页与向量编码占用。缓存字节来自`sqlite3_db_status`，不把PRAGMA缓存容量设置冒充实际内存，也不把编码或页大小当作RSS；该查询不在draw/收键路径自动执行

`delete_source`是受权的物理逻辑删除：稳定来源墓碑覆盖未来revision，事务内删除依赖它的知识、历史修订、FTS、向量和维护发布。即使知识后来改了来源，旧修订仍可追溯删除；重新索引或重新write不能复活墓碑来源。archive只改变可检索状态，仍可显式get

SQLite删除不承诺磁盘安全擦除：旧页、WAL、操作系统快照、外部备份可能保留旧字节。应用退出并关闭所有连接后，宿主可执行SQLite checkpoint/truncate及VACUUM；不能在仍有连接时直接删`-wal`或`-shm`。备份必须使用SQLite一致性备份API或停用并关闭所有连接后复制，不能只复制正在写入的主库文件。备份中的墓碑也需保留；恢复早于删除的备份会恢复旧知识，宿主必须重新应用删除清单。彻底移除项目应在停用所有使用者后删除数据库、WAL/SHM及其受控备份

## 可控后台任务

`MaintenanceRunner` 构造、服务装配、知识查询都不会启动后台工作。
默认 `enabled=false`。宿主显式调用 `serve(shutdown)` 运行可调间隔，
或手动 `run(JobKind, prefix)`。`run_due` 并行驱动付费和免费条件两条通道；
付费通道按核实/过期、去重、primer 提炼顺序执行，Historian 由上下文组件提交闭合前缀。
每个Runner可指定model、task_models、时间窗和预算。
task_models.dreamer是默认路由，付费工作逐字段覆盖model/fallback/thinking；
显式空fallback关闭回退，省略继承。修改策略时取消旧Runner并装配新Runner

模型注入MaintenanceModel。JobRequest/v2包含固定model、可空Thinking/v1、
有界token合同、知识快照、可选闭合前缀与显式空工具白名单。
前台管理权、文件写入权及工具保持隔离；模型只返回结构化候选Action。
生产适配器须复用实际模型的并发配额及取消，发送前执行该模型的tokenizer预算
与输出限制；max_tokens是输入加输出总上界，输入包含缓存，输出包含计费推理。
每次fallback重新授权来源并分别持久预留，失败与取消沿用已预留额度

任务实现：

- Verify/Expire写入核实证据或过期原因，CAS失败则整批不发布
- Deduplicate原子合并并supersede原事实
- ExtractPrimer创建有原始证据的项目问答；派生知识保留实际输入的来源依赖
- EvaluateNotes仅通过宿主注入的`ConditionChecker`读取显式允许的外部信号。条件成立且有非空证据才ready，不发模型请求；本次对话/将来agent动作不能当外部信号
- 检查器接收`Condition { checker, arguments }`，返回`ConditionObservation { evidence, next_check_ms }`。`ConditionService`和取消观察接口可由Lua/native实现；未成立条件的下一检查时间按note id/revision持久化，修改条件立即失效旧调度。发布仍核对租约与CAS
- Historian验证闭合前缀不变、P1—P4层号及来源完全一致。分层摘要和对应projection operation IDs在同一SQLite发布记录提交。失败不会产生半条发布

SQLite租约使用holder/generation/expiry；心跳每lease_ms/3刷新。租约丢失、停用或取消会取消token并丢弃实际执行future；模型/检查器适配器必须在future丢弃时停止真实请求/回收子进程。调用future被丢弃也会释放租约。发布事务再次检查租约、来源授权和revision。同代同动作重试幂等，不同候选冲突

`agent.knowledge_jobs/v1`是独立可信控制组件，提供enabled/set_enabled/run_job，不应放入模型ctx_*目录。退役或替换时，宿主先set_enabled(false)，取消并等待serve，再退役组件；组件装配本身不管理宿主创建的serve任务

## 配置和费用

`MaintenanceConfig::default()`关闭后台。`parse_json`拒绝未知字段、重复字段、零/负数/小数时间和token值；schedule/window上限一年，lease最少3ms。配置没有隐式旧格式转换

`jobs`严格接受bool字段`verify/deduplicate/extract_primer/evaluate_notes/historian`，省略的开关为true；总开关`enabled`仍默认false。关闭单项工作后不获取该job租约、不预留额度、不调用模型或checker，不阻断其他启用工作。仅启用`evaluate_notes`时`model`可为空

每轮付费工作按核实、去重、primer顺序执行并分别记录错误，单项失败不跳过后续工作；免费条件检查与付费队列独立轮询，即使模型仍在等待也能发布Ready，预留token和货币均为0。`job_statuses()`保留各job最近错误，`run_due()`在本轮所有启用工作收尾后返回首个错误；成功发布不会因另一job失败回滚。`serve()`不会因单轮失败退出。失败调用不自动重放写操作

`serve()`和应用后台保持固定两条串行周期，不为每个tick创建任务。checker首次返回Pending后，下一到期周期仍会检查外部条件，不等待在途模型；Ready仅按原note修订发布一次。独立宿主可并行驱动`run_paid_due()`和`run_notes_due()`，两者各自限制周期并使用原job租约。关闭同时取消两条通道，丢弃在途调用并释放租约

发起模型前用`BEGIN IMMEDIATE`预留该请求最大token和已知货币费用。同项目库的多个进程共用窗口计数，取消、失败、崩溃不退款，避免超卖。Publication同时保留实际input/output token usage和最大预留额。费用字段单位为微货币，报价为每百万token的最高价，不把token当货币

设置`window_money_micros`但没有`price_per_million_micros`会收到`UnknownPrice`，连第一次请求都不发送。没有货币限额且未知报价时，仅执行token限额；预留货币0表示没有货币预留，既不表示模型免费，也不等同于实际账单。条件检查无模型费用，不占模型预留。外部checker必须自身遵守宿主授予的读取/费用边界，不能暗中请求付费模型

## 宿主接点

本crate不修改agent context/runner和app启动。集成需要：

1. 统一ProjectIdentity/SourceRef与原文服务的类型或提供显式无损转换，并实现当前授权/来源revision/digest检查
2. 选择项目state路径，在可信装配层固定principal；给模型工具注册层映射生成的ctx_*方法，不传递维护/数据库控制权
3. 将用户显式开启的维护配置转换为Runner，注入共享模型预算/可取消模型适配器与受限外部checker；退出/停用/热替换先取消收尾
4. Historian的SQLite发布属于持久handoff，尚未修改context投影。上下文单写者必须复核会话revision/source digest和operation IDs，原子提交其摘要与投影状态并记录消费publication身份。不能只看到这里发布成功就隐藏原文
5. 历史消息/Git 提交由宿主在持久化确认后通过 `index_original` 显式摄取。
   本 crate 的档案索引只提供候选，`original` 与档案预览仍复核当前原文主体、
   精确来源、依赖和墓碑。事实共享不扩大原文权限；完整会话恢复仍由原文服务负责

## 验证

```sh
cargo test -p magumu_knowledge
cargo clippy -p magumu_knowledge --all-targets -- -D warnings
cargo fmt -p magumu_knowledge --check
```

测试只用临时SQLite、合成来源、注入式ScriptModel及外部信号fixture。包含真实子进程租约竞争、重启后的费用和墓碑、结构化core调用/退役、撤权后rerank预览、中文FTS、来源更新向量失效、P1—P4发布、关闭零请求及在途模型future实际销毁。被ignore的lease_child仅由父测试带临时路径启动，用于执行并发验证
