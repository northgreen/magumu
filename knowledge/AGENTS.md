# knowledge 项目知识组件

包名`magumu_knowledge`，独立于agent业务Snapshot和Journal。只处理已授权的项目事实、意图、primer与维护handoff；原始会话仍由原文组件持有

- `types.rs`定义ComponentValue身份/来源/事实/note/primer/错误；不得使用路径字符串当授权
- `store.rs`在同步SQLite事务内维护CAS修订、证据、状态、历史与删除墓碑；transition_many在单个BEGIN IMMEDIATE内验证1..50个唯一ID及预期revision，任一失败全体回滚；不跨await持有RefCell或事务
- `mutations.rs`复用事务内插入/合并和删除依赖清理，宿主工具与维护任务不能复制这些不变量
- `schema.rs`维护唯一SQLite schema，user_version=3，未知更高版本拒绝。v1/v2显式补齐原文、condition_checks和semantic_usage表，不降低版本
- `original_events`在既有schema初始化时补齐并回填不可变来源元数据，单调sequence供存活reader增量同步其他连接的提交；不返回正文。被删除依赖拒绝的未来派生来源也须事务提交墓碑并失效索引，不能仅丢弃摄取事务
- `search.rs`提供FTS5、短字面量、可选embedding/rerank融合。原文search_originals_filtered在实时授权后、页截断前调用宿主纯约束，不在过滤器发请求或写入。任何preview在输出前实时授权；索引不拥有原文
- `Entry`为v2，recorded_at_ms是首次发布的UTC毫秒，更新/归档保持，旧JSON缺失保持None不回填
- `SearchQuery`为v3，增加授权排序结果offset（0..10000）；SearchSelection为v2，from_ms/to_ms含端点，日期先于各类候选截断和远端调用。旧日期未知只在不限制日期时匹配。携带类型化SearchSelection与当前可见条目ID；来源类别和note作用域先于词法500条、向量500条、待索引100条和结果limit截断，排除来源不占候选名额
- `vector_async.rs`是生产向量评分路径：至多64行/2MiB编码页在线程上解析并计算，页间yield，分数只留前500；不得跨await持有SQLite借用。同步search只用于小规模离线路径
- `metrics.rs`只为可信宿主提供显式资源采样；sqlite3_db_status的FFI被同步连接借用包围，输出指针不逃逸，禁止跨await或暴露sqlite裸句柄
- `component.rs`通过component_interface公开ctx_memory/ctx_note/ctx_search；principal为宿主授予，不能从模型参数获取
- `maintenance/`分离配置、费用准入、租约、事务发布与模型/外部条件执行；默认off，不在构造或组件装配时spawn任务
- task_models中dreamer是后台默认路由，verify/deduplicate/extract_primer/
  historian逐字段覆盖；fallback省略继承，空数组关闭。每次实际尝试分别预留，
  回退前重查来源授权、取消与费用窗口；condition checker没有模型路由。
  MaintenanceConfig/v3与JobRequest/v2包含路由/推理策略，Thinking/v1为封闭枚举
- `maintenance/config.rs`的jobs严格分项控制五种工作，总开关默认off；worker免费条件与付费队列独立轮询，失败逐job留存，禁止用首个模型失败短路其他工作或自动重放写入
- `MaintenanceRunner::serve`与宿主background各驱动固定的付费/checker两条串行周期，分别复用run_paid_due/run_notes_due的周期戳和job租约；不得逐tick spawn或await整个run_due阻塞后续checker。两通道共用关闭取消，发布仍走同步SQLite事务
- `maintenance/condition.rs`公开Condition/ConditionObservation与可替换condition服务。SQLite note条件是持久化边缘，组件调用禁止JSON字符串wire；下一检查按id/revision持久化，外部返回不能绕过发布CAS
- `reserve_budget`是语义与维护共同的发起前持久准入入口；取消不退款。semantic_usage保存真实输入usage，不存凭据或正文
- MaintenanceModel的take_retry_reservations回收当前串行请求中宿主Provider额外attempt的持久预留；Runner合并到候选/fallback累计及Publication回执。首attempt仍由Runner准入，额外attempt必须在HTTP前经原core观察者准入；预算失败保持原Knowledge(Budget)

SQLite连接和能力为LocalSet内Rc资源；各进程使用独立连接。所有写事务BEGIN IMMEDIATE、CAS和向量失效同步；不要引入JSON业务分派，持久化payload/用户配置JSON例外。rusqlite启用bundled及fallible u64↔SQLite INTEGER转换，不靠as截断巨大输入

宿主必须实现SourceAuthority的当前身份、授权、来源存在/revision/digest复核。publication和派生事实必须保留实际输入来源，删除覆盖旧修订及未来revision；物理页/WAL/备份不宣称安全擦除。删除和备份合同见README

MaintenanceModel和ConditionChecker不继承前台管理权限，显式空tool_allowlist。停用和丢弃future必须停止真实工作，先取消Runner/serve再退役组件。历史闭合前缀由context分支提供；这里的发布记录仅是持久交接，不能在此直接改context投影或提前隐藏原文

测试仅用临时库与脚本模型，不读真实用户库/配置，不调用付费服务。先运行本crate测试与Clippy；`processes.rs`父测试实际执行被ignore的辅助子进程。根Cargo.lock是唯一锁文件，沿用共享target且dev/test不启用debug/incremental
