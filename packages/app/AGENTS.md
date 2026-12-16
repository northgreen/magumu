# 应用装配

TUI、headless 和 ACP 共用 `product_entry::run` 管理入口激活、驱动和退役，
并在同一 `Application` 中装配。各入口保留自己的调用作用域和协议职责。
TUI 的前台仍在专用 UI 线程；ACP 在关闭连接后退役入口与协调器绑定。
运行失败保留原错误，运行成功时返回退役错误。

基础可信主UI首屏后，以深色模态浮窗提供仅本次、记住当前worktree、保持受限
三选择；项目来源获批后才装配。保持受限或关闭确认窗保留基础UI，等待与失败
在当前UI反馈。同一Application、Desktop和Terminal承载整个启动生命周期。
批准绑定目录身份、配置及可执行来源摘要；AGENTS、APPEND_SYSTEM及支持格式
的文档变化独立于信任摘要，文档引起的目录mtime变化保持已有批准。
保留首次装配前后的来源一致性检查，运行期间沿用启动快照；配置及指令文件
扫描、watch和reload退出运行循环。磁盘修改后Agent、会话、窗口和草稿继续保留。
--review-project重新审查，--restrict-project撤销并保持受限；LSP、凭据argv及
项目组件的可执行来源须纳入同一来源审批。headless及显式信任参数沿用原语义，
持久批准变化在下一次启动读取。用户语义见doc/dev/app/CONFIGURATION.org。
scripts/dev-run按发行清单临时装配，--all选择扩展能力，远程服务由配置启用；
透传参数位于--后，使用共享target，退出回收装配目录。

Startup通过`app_startup_stage`记录启动阶段；`elapsed_ms`为累计值，
`duration_ms`为相邻检查点差值。诊断前只缓存阶段名和数值，日志仍在严格配置
校验后创建，再回填早期阶段。来源加载至配置bootstrap共用有界跨线程Schema
编译批次，Reader就绪后释放缓存；文件配置启动时读取校验一次，实时授权沿
原受管调用路径逐次校验。

Windows入口`package.ps1`及Unix入口`package.sh`直接执行发布装配，
路径按参数原样传递，编译并发由Cargo协调。两入口按发行规格构建应用、worker、
官方模块及完整资源，再校验独立装配目录。worker平台实现及实测边界见
`doc/dev/tui/MERMAID.org`。

`distribution.json`是严格JSON构建规格，format为2，顶层`build_targets`的
每项仅含`package/kind/name`，kind为bin/lib/example。`distribution_build.py`
按真实Cargo metadata校验包、目标及crate-type，拒绝未知字段、重复目标、
缺失、歧义和种类错配；二进制唯一绑定bin，模块唯一绑定lib或example。
完整发行目标一次Cargo调用统一求解features；部分模块选择按同种类目标核对
精确选择集合后合批构建，避免交叉选择额外目标。
共享target按profile记录源码内容摘要和按本地包归属的产物状态。
同工作区、共享输入及包集合一致时，仅刷新源码或本包产物变化的入口；
外部依赖的产物变体交给Cargo核验。工作区切换或共享身份变化刷新全部入口。
外部Cargo编译后同路径恢复旧源码时，仍由本包产物变化触发纠正。
脚本构建按共享target/profile互斥；装配期间的直接Cargo调用须串行安排。
真实缓存回归：`python3 packages/app/tests/build_cache_runtime.py`，覆盖旧mtime回切、
回拨时间戳修改、外部Cargo单包纠正、同路径源码恢复及热构建入口mtime保持。

`make dev`与`make sweep`均调用`dev_maintenance.py`：持BuildFreshness锁构建
完整dev binaries和全部官方模块，保护当前产物链的指纹atime，再预览、回收并
重建复验。扫描通过临时metadata视图限定到debug，release位于扫描根之外；
examples和incremental全部保留，旧测试可回收。`DRY_RUN=1`仍执行热身构建、
保护atime及构建状态更新，旧产物保持原样。要求cargo-sweep 0.8.x；截至
2026-12-08该系列已停止维护，项目接受此选择。
默认CARGO_TARGET_DIR从Git common-dir定位主仓库根target，显式配置可覆盖。
外层锁仅约束遵守脚本入口的操作，裸cargo clean/build/check/test须与整轮维护
串行协调；起步前进程列表检查仅作辅助。维护失败以DevMaintenanceError报告。
定向回归：`python3 packages/app/tests/dev_sweep.py`与
`python3 packages/app/tests/dev_sweep_runtime.py`；后者使用隔离真实夹具验证保留与fresh。
维护步骤见`doc/dev/CONTRIBUTING.org`第6节。

MCP、VCS和文档格式业务库为rlib，同包module.rs通过独立cdylib example
导出magumu_mcp_module、magumu_vcs_module和magumu_document_formats_module。
双部署示例同样导出composition_dual_components_module，其发行范围由示例
指南维护。dev映射debug，release映射release，自定义profile使用同名目录；
example库从产物根examples/读取，普通lib与bin从产物根读取。
装配保留原模块名与modules/安装位置；`release-manifest.json`保持format 1，
模块记录仅投影name/role/interface/path，构建字段留在源码规格。

规格回归：`python3 packages/app/tests/distribution_build_contract.py`，覆盖严格解析、
Cargo绑定、跨平台产物路径、profile映射与发布投影；发布清单和共享锁回归：
`python3 packages/app/tests/distribution_inventory.py`。固定宿主fixture继续使用独立临时
cdylib，在宿主固定后单独编译，并保留宿主摘要检查。

`package.ps1`的相对Destination按调用目录解析，CARGO_TARGET_DIR按Cargo仓库根解析；两个exe和config.example.json直接写入安装根。`python3 packages/app/tests/package_paths.py`以实际PowerShell和假cargo验证dev/release、相对/绝对路径、空格及元字符，不冒充Windows可执行程序运行验收

`tests/packaged_diagram.sh`独立验收安装后的宿主/worker：含空格元字符目录、本地SSE、CJK flowchart/mindmap、终端恢复。它不运行动态模块替换，也不能代替完整`packaged_presentation.sh`；两个脚本的验收结果须分开报告

`tests/pty_collaboration.py`使用真实PTY、pyte与临时回环模型验证群命令、
去重投递、角色来源及恢复画面。恢复同时比较Journal与HTTP请求计数，
正常退出检查termios及进程组；`MAGUMU_BIN`可指定完整安装的宿主。
`tests/pty_interruption.py`在真实SSE生成期间插话，比较同Run续接、
部分正文、收到用量及原消息顺序，并独立观察恢复期HTTP零新增。
`tests/pty_interruption_tools.py`以真实双进程工具和临时文件闸门验证
工具执行期间插话，保完整批次原序回执确认及随后同Run续接。

`presentation.rs`将严格Config.theme转交Desktop唯一Appearance。根ThemeConfig与
ThemeSettings逐字段绑定；分层中的高亮assignment整体替换且记录来源。
构建及安装须同时包含同目录magumu-diagram-worker，由magumu_diagram_worker
包提供。package.sh按发行规格装配完整发布物，构建阶段核对当前工作区缓存身份，
必要时刷新本地target根mtime，使共享target选择本工作区同包产物；源码内容与
共享依赖缓存保持原样。真实agent本地SSE、主题VT颜色和固定宿主晚编译renderer
见tests/pty_presentation.py，内嵌Cargo仅锁外层；packaged_presentation.sh实际
运行安装后的宿主与worker。

包名和二进制名 `magumu`。main.rs 的后台 LocalSet 持有应用所有者、Actor、
Journal 与组件管理。交互入口使用独立的 core 控制线程和专用 UI 线程；
ui_runtime.rs 通过拥有型设置、快照及受管能力完成启动交接。
UI 线程负责终端输入、绘制和视图提交，普通 worker 与 compute 由同一
Application 管理。入口负责配置加载、模型和工具装配、日志恢复及运行方式选择。
Headless 和 TUI 冻结一次性启动输入，通过 `PreparedAssembly` 安装入口；
TUI 首次审查和已有信任的启动共用入口，保留首屏、确认与后端交接的次序。
ACP stdio 安装 Provider 与其协调器绑定，连接排空后按逆序退役。三种入口
沿用原 Application。DEBUG 日志的 `app_entry_assembly` 和
`app_entry_component` 提供实际宿主身份、实例和绑定；模块在连接内按需加载。

## 执行预算与装配

根 `execution` 复用 `composition_host::ExecutionSettings`，仅接受
`workers/cpu_concurrency/queue_capacity/max_waiters/max_payload_bytes`。
workers 与 cpu_concurrency 默认为可用逻辑 CPU 数 clamp 到 1..4，范围均为
1..64；queue_capacity 与 max_waiters 默认 64，范围均为 1..65536；
max_payload_bytes 默认 16MiB，范围为 1..64MiB。未知字段、重复键、零、
非法类型和 null 在配置边界拒绝；Catalog、Reader 与 Schema 使用同一声明。
用户配置步骤见 [配置指南](../../doc/dev/app/CONFIGURATION.org#多线程执行预算)。

Application 启动后、业务准入前调用 configure_execution；相同设置幂等，
已提交设置的变更返回 InvalidDefinition。配置由应用持有完整事务，取消
观察 future 只释放等待，提交或候选清理仍推进；shutdown 接管该事务。
ExecutionHandle 可发送到目标域建立 LocalHost，后者仅授予数据观察和局部
ExecutionScope，应用关闭权留在主域。provide_on 必须显式选择同应用域。

多个 Agent 的 Loop 按身份共享固定 worker，同一 Agent 的后续 Run 复用域。
Coordinator、Actor 与 Journal 保留后台单写者；UI、Buffer、Frame 留在专用域。
模型 Factory 按 Provider 与工作域复用，全局 quota、凭据和校准沿用共享
所有者；缓存与 pending 边界见 [模型约束](../model/AGENTS.md#工作域与共享状态)。

文件扫描、图片处理和 Markdown 围栏提取共用应用 compute。compute 固定
创建时 Tokio Handle 的阻塞池，跨域克隆共享 CPU、项数、字节和等待者预算；
离线构造延迟到首次提交绑定。计算闭包只接收拥有型数据，接受后即使观察
取消也持有许可直到结束。图片输入沿用 8MiB 上限，source 最长 1024 字节，
按图片实际字节加 source 字节精确计费。Mermaid 仍由进程硬限制隔离。

shutdown 先取消根并接管配置事务，退役所有权树、关闭 core 与主 executor，
再排空 compute、关闭并 join worker。最终代码 guard 在 TLS 析构后释放。
清理故障保留 Faulted 或原错误，禁止跳过失败阶段强行卸载。
活对象保持创建域；换域使用组件重建或替换，stage_local 跨 worker 明确拒绝，
统一 core 服务槽的 cutover 可跨域提交。

ACP独占stdio入口为`--acp-stdio`；`--external-agent NAME`显式选择完整外部执行
提供者，独立于`--model`。两者均复用现有Client/Coordinator；协议、信任、取消及
恢复边界见`doc/dev/app/ACP.org`。`tests/acp_stdio.rs`使用独立官方SDK和回环模型，
`tests/pty_acp.py`使用真实Linux PTY与独立stdio假Agent，测试根隔离HOME/XDG

ACP官方SDK只链接独立magumu_acp_module动态库，按官方发布清单分发。
acp_module.rs仅在app层调用Installation.module("magumu_acp_module")，把拥有型
ModuleLocation的path/SHA交给ACP薄宿主。生产入口没有环境或项目同名库后备；
普通配置/Schema发现不加载它，最终DLLopen须再次核对冻结映像摘要。
宿主acp只持可唤醒传输、进程回执和原Coordinator桥；stdio与外部Run的协议
子Scope均须在模块退役前关闭，以释放取消回调和代码租约。ACP测试的SDK及
tokio-util/compat必须显式列在dev-dependencies，避免依赖实现库的传递feature

启动配置的默认角色通过 DesktopSession::configure_default_role 冻结，
普通 `/agent 名称` 使用该角色，经原 Client::command 创建；
`/agent 名称 角色 [模型] [工作区]` 的显式选择及历史角色保持原身份。
所选配置导出的 Schema 通过 configuration/role_schema.rs 将 default_role
限定为现角色名称或 null

`knowledge.rs`按repository身份在私有state/knowledge目录打开独立SQLite，--memory使用内存库；Git common-dir与JJ repo指针共享仓库事实。agent::knowledge负责实时来源授权、原文索引和ctx工具，KnowledgeBackground等待模型就绪后按严格knowledge配置决定是否spawn维护。默认关闭无后台HTTP，关闭先撤权取消再等待回收；用户合同见doc/dev/app/KNOWLEDGE.org

`pty_knowledge.py`以Headless写库后真实重启，验证新agent读取共享事实但展开他人来源返回`Knowledge(Denied)`，再切回原agent核对精确原文；默认关闭维护时总计7次前台HTTP、零后台请求

`pty_semantic.py`使用真实回环embedding/rerank、Git提交原文、显式HTTP checker及持久重启，采样真实PTY写入到VT屏幕的输入分位数；`pty_ui_candidate.py`验证失败保旧、成功保Window/Buffer身份和零Run。`knowledge.jobs`分别控制五类维护工作，免费checker独立周期，不能被付费请求或额度耗尽饿死。配置示例、SQLite schema断言与公开DTO版本须同步

`components/`提供同一Application中的可信模块清单与管理入口。模型/工具等非UI组件在任务前装配，UI组件在Desktop挂载后装配；headless跳过UI项。模块配置在packages/app/src/configuration/application/components.rs严格校验，路径相对声明文件；app.diagnostics/v2直接返回enabled/dropped/write_errors结构化计数，subscriber守卫仍覆盖整个应用关闭

完整应用先装配基础可信UI并显示首屏，再完成项目信任选择与获批来源装配。
官方UI提供者、命令、图片预算、语言和主题按来源授权分阶段准备；项目代码的
执行始于批准之后，可选代码仍经Manager/C ABI加载。package.sh
通过 cargo metadata 精确选择目标，按共享缓存身份决定入口刷新，再构建与复制发布物。
`tui_startup_stage` 分开记录 Desktop、setup、Terminal、首帧及首输入，
`official_startup_stage` 和 `native_image_stage` 仅记录阶段、身份、字节数与耗时

`python3 packages/app/tests/pty_components.py`先固定并启动app，再单独编译未知原生
模型及面板，验证主请求链、命令、同路径重编译替换、卸载、宿主SHA256与
终端恢复。模块fixture复用公开agent/TUI DTO和MessagePack ABI v2，模块
实现保持动态装配；临时构建清单与目录会清理。复用根target且关闭debug，
日常增量编译沿用根profile，夹具独立profile按测量要求配置

PTY组件测试在宿主进程退出后回收app_late_*包的库、depfile、deps和fingerprint，不清理共享依赖；固定宿主hash验收期间不得并行运行会重新链接app的cargo test/build

`logging.rs` 使用 tracing 的 JSON 层和 tracing-appender 有界后台队列，诊断日志与业务 Journal 分开。默认用户状态目录 magumu/logs/diagnostic.jsonl，每份5MiB，保留3个备份；跨进程锁保证完整行写入和轮转。CLI支持 --log-dir、--log-level、--no-log，MAGUMU_LOG 为级别默认值。--memory 不关闭诊断日志

HTTP模型在response_headers/response_body阶段以model_transport_error记录固定原因链、reqwest分类、已收字节/块/帧、残留缓冲与耗时；model_stream_protocol_error区分坏帧和缺少DONE；model_stream_stopped.completed仅在SSE终态验证通过后为真。协议元数据仅固定分类/数值，不记录任意header。model_transport_logging.rs使用本地截断响应/正常EOF/坏SSE/完整流验证事件及脱敏，不引入自动重试

只启用 magumu_agent、magumu、magumu_tui、magumu_perf 日志目标，不通过 RUST_LOG 放开 HTTP 依赖。禁止对 Command、Message、ToolCall、配置对象或错误正文整体 Debug/Serialize 记日志；只记录已审核的事件名、身份、数量、状态、错误类型、HTTP状态及耗时。模型密钥在配置加载后登记给最终文件写入器统一脱敏；错误输出的业务正文仍与诊断文件分开。panic 仅记录位置，不记录可能含用户数据的负载

Logging 守卫必须覆盖运行时关闭并在 main 调用 process::exit 前释放；正常及 panic 展开都刷新后台队列。诊断队列饱和允许丢弃，写入失败/丢弃退出时报告计数；不得声称诊断日志具有 Journal 的业务恢复或掉电持久化保证。测试 cargo test -p magumu --bin magumu --test logging，覆盖轮转、并发、脱敏、参数和退出刷盘；PTY检查终端无诊断污染及panic日志落盘

生产装配没有隐式DemoModel，--memory仅禁用磁盘历史；无模型保留agent和配置引导，生成任务返回NoAvailableModel且不创建Run。真实HTTP端点和凭据环境变量名必须显式配置

每个Provider可选timeouts对象：connect_ms/response_headers_ms/read_idle_ms，单位正整数毫秒或null无限，省略使用30s/180s/180s。响应头计时含连接过程，流空闲每块重置，无HTTP总时限。应用配置无根version与Provider.adapter_version，拒绝旧根models或全局上下文预算。Adapter按发布名称唯一解析major。strict配置与真实TLS握手停滞/延迟响应头/停滞流/持续慢流/无限等待取消测试见packages/run-controller/tests/model_timeouts.rs

`sources/`负责标准config/state/cache目录、严格配置分层、可信指令快照、来源服务及命令。Unix使用绝对XDG目录，macOS用Library，Windows用Known Folder API；新建Unix目录0700，已有目录不改。旧历史只走显式迁移

`sources/migration.rs`与`migration/inventory.rs`拥有`magumu migrate`：默认dry-run，apply持有迁移/Journal/诊断锁与SQLite写事务，私有备份含原件和SHA-256清单，正式来源及Journal/SQLite校验后原子发布。已有目标和特殊文件明确拒绝，失败保留原件与备份，多目录逐个提交。用户合同见doc/dev/app/MIGRATION.org；测试仅用临时fixtures

`sources/skills.rs`及`skills/`拥有独立Settings/Schema、SkillCatalog和受管app.skills/v1。只冻结frontmatter元数据，正文在显式use读取；默认global/skills及可信项目.magumu/skills，额外根跟随配置来源信任。system目录排除正文和计数，稳定排序；跨工作树与撤权必须移除项目项。两种slash入口共用展开及正常用户提交，正文@保持数据；命令/参数候选按generation/revision拒绝迟到结果。用户规则见doc/dev/app/SKILLS.org，测试skills.rs、skill_commands.rs和pty_skills.py

指令、技能及预设内置识别md/markdown/mdown/mkdn/org；正文保留原格式。
documents配置归document-reader::Settings所有，Schema离线导出；默认装配随包
magumu_document_formats_module，源码执行缺少官方清单时仅内置格式。
sources/reader.rs在原Application受保护初始化段内加载受管portable组件，
再异步初始化来源；instruction-sources查询也经过真实shutdown且保持零模型装配。
扩展名完全由Reader.describe发现，调用只传已授权text/format，文件路径留在宿主。
指令在每个Agent启动时经Reader异步读取并冻结，读取失败放弃该启动候选。
技能与预设的显式目录刷新沿各自受管入口执行。
同目录AGENTS或APPEND_SYSTEM出现多个格式时返回AmbiguousFormat。
Org技能元数据取文件顶部#+NAME/#+DESCRIPTION、#+PROPERTY或property drawer，
字段名忽略大小写并将下划线规范为连字符；重复字段拒绝，布尔值仅true/false。
发现阶段只取16KiB内的文档头，显式展开才读取完整正文。

技能及预设异步初始化先创建空目录，再经同一Reader发布首个完整代次；
同步发现与异步发现共用设置校验。官方安装校验通过真实组件工厂逐格式读取
Unicode指令并关闭Scope。格式专项验收入口为document_reader、
document_reader_lua、document_reader_security、document_presets和
document_skill_http；固定产物FFI用MAGUMU_TEST_DOCUMENT_MODULE显式开启。
document_formats_cli.py验证隔离安装与卸载，pty_document_formats.py通过
--binary选择已安装宿主；两者均使用临时用户目录与本地模型服务。

自动配置为内置默认→全局config.jsonc或config.json→可信项目.magumu/同名候选；
同目录双文件报歧义。--config优先于MAGUMU_CONFIG，显式模式仅一个外部配置。
用户配置和Keymap共用composition_config::ParsedDocument；接受行块注释和尾随
逗号。每层先拒绝重复键/未知字段，数组整体替换，null仅明确可空字段合法；
路径先按各来源文件目录解析再合并。--trust-project由可信CLI授予当前工作树批准。
Keymap自动读取平台config目录keys.jsonc或keys.json，双文件歧义，缺失使用默认；
显式--keys优先且缺失报错。项目Keymap仅由--keys显式选择，读取复用可信常规文件
及大小边界。Bindings消费已解析Value，standalone检查和启动共用单次文本解析

`model_catalog/`从Pi安装元数据发现1.5.2纯数据manifest v6，先内置目录、再较新models-store缓存、最后models.json覆盖。仅读有界常规JSON文件及元数据白名单；Unix非阻塞open防止预检后被替换为FIFO。不执行JS、命令或认证。`config models import-pi/list/show`为零业务启动CLI；输出原子替换。测试使用合成目录，真实安装验收隔离PI_CODING_AGENT_DIR，避免读取用户凭据

全局AGENTS.md与工作树根到agent.workspace/明确active祖先链累加，APPEND项目优先全局回退。
InstructionStore按Agent身份保存不可变快照；每个Agent启动时独立读取最新指令，
同一工作区的新Agent也须重新读取。后续请求、检视及在途请求复用原快照，旧
RequestRecord保持原值。SHA-256/generation记录冻结来源身份。
受管来源组件提供配置来源与指令清单查询，检视只读取冻结数据。
指令、匹配角色及已选模型层保持同一Agent的快照身份，避免异步读取混用正文。
每文件2MiB/每作用域8MiB，检查常规UTF-8/BOM及symlink根；来源查询默认仅返回元数据。
文件发现范围及信任规则见doc/dev/app/CONFIGURATION.org。

冻结来源复制与磁盘读取共用总预算校验；全局APPEND也计入每作用域8MiB。
Agent启动准备超限返回TooLarge并放弃候选，已有Agent快照及generation/digest
继续保留，指令按完整正文校验预算。

`sources/context.rs` 装饰 `agent.context/v8` 的完整与窗口投影，
复用原恢复、检索、Historian、计数与压缩取消。
装饰前在原受管来源中冻结指令、角色、模型、技能及语言；纯拥有型装饰交共享计算池，
按分配容量计费，返回后沿原上下文服务继续投影。装饰期间保持来源快照代次一致。
guidance与project共用decorate；前者服务外部完整Agent，后者服务实际生成和检视。
Projection v4的workspace和可选role身份来自Coordinator冻结Prepare；独立投影可省略角色。
PromptInstructions v3按公共规范、模型层、
全局/项目、角色、APPEND、Skills分层组装；Projected与RequestRecord.instructions保留
同一次冻结的来源清单。角色文件仅替换角色层，后台摘要保持专用提示词。
`sources/model_prompts.rs`按远端ID选择可信项目、标准全局目录或内置层，
显式prompt_file整层覆盖并以声明文件确定批准根。语言逐请求读取有效UI快照，
headless使用启动配置；实时变化保持在尾部数据段。规则见doc/dev/app/MODEL_PROMPTS.org。
同一Agent及目标模型复用已选正文，角色提示词修改保留已有Agent的冻结正文；
新Agent按当时有效角色与最新指令准备快照。权限与工具准入仍按当前配置检查。

默认按规范化工作区在标准state目录保存数据。--journal覆盖路径，--memory
禁用磁盘持久化，两者互斥；文件配置变更随应用重启生效，指令更新通过启动
新Agent生效，/inspect instructions读取当前Agent的冻结清单。

示例位于 config.example.json、roles/、prompts/、tools/greet.json 和 keys.example.json。提示词路径以配置或角色文件为基准

无界面模式不静默批准权限请求。失败或取消返回非零；超时或错误时始终 shutdown 引擎。TUI 要求终端输入输出，重定向时使用 --headless

真实终端回归：`cargo build -p magumu && python3 packages/app/tests/pty_smoke.py`。脚本创建临时工作区和日志，通过真实 PTY 粘贴、窗口缩放及按键验证任务状态和终端标志，并清理临时文件与进程

PTY屏幕断言依赖packages/app/tests/requirements.txt中的pyte，通过VT屏幕模型检查增量绘制。验收任务之前应等待最新AwaitingReview及revision实际可见，不绕开Coordinator的过期版本拒绝

`python3 packages/app/tests/pty_approval.py` 额外启动本地 HTTP 模型，在真实收件箱中授权文件修改，并检查文件内容和恢复后的模型请求

`python3 packages/app/tests/pty_model_error.py` 独立生成临时配置，验证模型 HTTP 错误在对话中可见，并在切换有效模型后继续回复，不依赖用户配置或真实付费服务

`python3 packages/app/tests/pty_long_output.py` 使用本地模型读取四份长文档，验证工具结果的预算投影、原文保留和最终回复及完成状态的真实终端可见性

`python3 packages/app/tests/pty_windows.py` 在真实 PTY 中检查共享草稿分割、浮动/关闭、Tab引用、SGR鼠标焦点、模态拦截和resize；窗口操作不能产生模型任务或把草稿写入诊断日志。CLI和授权测试使用临时生成配置，不依赖用户已移动的示例文件或dist中的真实配置

`pty_window_wrap.py`使用回环SSE及临时Journal，在相邻会话窗口和四次resize中
核对完整Markdown/代码、共享分隔列与终端末列；逐次VT draw捕获自动换行，
退出前持续排空PTY并核对原文及终端恢复。

`pty_smooth_scroll.py`比较默认平滑与低运动模式，按真实VT源行检查目标合并、
反向、PageUp/Down、活动中切Tab和resize；每模式20次单键采样、到位后
600ms输出及进程CPU tick。ZWJ测试直接读pyte单元格，避开display单码点
拼行限制；宽字边界仍由Screen.draw逐次检查。流式回看测试按12次滚轮的
36行目标等待终态，再核对追加内容前后锚点，不能用固定延时假定动画结束。

`python3 packages/app/tests/pty_keymap.py`验证严格新版--keys、独立视图Mode、窗口Hydra连续操作和Esc、Bracketed paste及describe-key不执行。pty_components.py还在固定宿主运行后独立编译模块，经ui.actions/v3和Buffer.keymap注册原生动作/F2，核对实际画面和安全退役。完整按键规则见doc/dev/tui/KEYMAP.org

`config_sources.rs`/`instruction_sources.rs`/`source_cli.rs`只用合成目录或隔离HOME/XDG。`instruction_requests.rs`捕获本地HTTP实际system、在途重载、RequestRecord保留及多worktree信任边界。`python3 packages/app/tests/pty_sources.py`验证真实来源命令、候选接受/派发、重载失败保旧、正文不显示和终端恢复，不创建模型任务
