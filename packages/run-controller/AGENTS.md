# 运行控制与持久提交

包名 `magumu_run_controller`。本包负责 Run 准入、执行租约、取消、排空、实时授权复核、
跨领域候选提交与 Journal 确认。应用通过 `StartedSession` 分别取得私有运行句柄和
`magumu_session_api::Client`；界面与协议消费者直接依赖会话 API。

## 状态与规则归属

- `session-api` 声明对外命令、查询、事件、快照视图及明确错误，提供受管客户端合同。
- `context` 拥有历史投影、物化、压缩、恢复来源、计数权重与提示词算法。
- `tasks` 拥有任务图、预算、开始门控、完成、停止、拆分与审查规则。
- `collaboration` 拥有成员、消息、结构化提及、路由去重与投递决策。
- `model` 拥有模型目录、设置、凭据、HTTP、计数和网络记录，运行侧只保留身份适配。
- `knowledge` 拥有知识存储、检索以及语义协议编解码与结果校验。
- `tools-provider` 拥有工具合同与可选运行实现；本包适配实时授权与 Run 关联。

本包中的领域同名模块只负责受管调用、当前身份获取和候选提交，算法委托所属领域。
新增领域规则应进入相应领域包，禁止以统一业务逻辑名义在本包聚集新的独立能力。

Agent 邮件由 `mailbox.rs` 连接现有会话调度。空闲收件人获得合并的邮件处理轮次，
运行中来信在后续请求准入时交付；交付身份随 checkpoint 确认。
`Snapshot.scheduling` 以执行项 ID 为键提供实际等待原因。
普通会话委派通过 `TaskMetadata.delegated_from` 保留来源 Run，
显式任务委派沿用 parent；两种来源都持续参与实时权限求交。

## 提交与执行顺序

Engine 保持单写者。耗时准备在 Actor 外进行，返回后核对 Run、租约、会话、来源、
策略修订、工具代次、实时授权与取消。任务候选以增量应用，群候选核对局部读集后合并；
检查失败保持原状态。取消、投递及发布效果在候选应用成功后由真实宿主执行。

最小 agent Loop 保持请求事实确认后调用模型，助手事实确认后准入工具，工具批次
排空并原序配对后准备下一轮。Drained 及业务终态的对外确认继续等待 Journal 回执。
写盘失败停止新准入；取消先发信号，再等待实际子域及受管调用排空。

同一 Actor 事务内的结构发布先记录序号，persist 构造一次最终写入载荷，
以该载荷的序号锚定此前的事件及确认。持久模式的首批写入沿用完整快照；后续
批次只复制新消息尾段，以 FIFO 中上一批的绝对消息序数为基线。已投递的各批
继续按各自的 SQLite 回执原序确认。正常写入和关闭收尾均经受管 Journal，
保持策略门面、授权及代码租约。后台事务与 UI 使用独立执行域。

`journal/entities`以事务保存更改的实体，新增原文与实体根在同一事务确认。
来源旁路锁保护旧JSONL的流式迁移；临时库校验及发布完成后保留来源原件。
`journal/history`提供固定水位的来源目录和正文分页，`components/history`
作为Journal组件的只读附加导出，共用稳定owner、连接及后台I/O。
合同见 `doc/dev/agent/HISTORY.org`。增量检查点通过 SQL 键保留旧消息，
原文正文不参与后续批次的复制与编码。其余实体元数据仍逐项比较；启动恢复、
执行的冷投影和 UI 仍使用完整快照适配。

工具单项返回观测冻结`finished_ms`并展示`awaiting_batch`，完整批次
排空后的事实继续拥有输出、错误与终态。资源确认期间展示
`awaiting_resource`；恢复将这两类未提交工具记录标记为中断，并保留
已观测的返回时间。卡片耗时使用单项时间，批次等待期间保持原值。

公共协议身份由 session-api 的同一生成源提供，动态模块继续使用 C ABI。
Scope、授权、代次与清理链均经 core，内部领域传递使用结构化数据。

## 配置与装配

完整 Config 由 app 聚合，各领域设置及 Schema 以所属领域为唯一声明源。
启动装配、模块选择和 UI 设置由 app 负责。权限实时求值、Run 资源关联与候选复核
使用原 Application，跨域共享身份及预算。后台知识工作默认关闭。

宿主通过 `start_for_initialization` 暂停调度启动，并独占 `StartupHold`。
准备期间继续处理管理命令和 checkpoint；模型恢复及初始 Agent 准备完成后，
显式释放许可才开放任务、邮件和审查调度。失败时关闭原 Application。
普通 `start` 系列入口保持服务就绪后直接调度的语义。

源码与测试复用根共享 target，Cargo 编译按统一构建锁协调。日常验证选择涉及的
领域及运行集成目标，禁止将全工作区测试作为常规快速门禁。

## 验证入口

```sh
cargo check -p magumu_run_controller --lib
cargo test -p magumu_run_controller --test resource_admission
cargo test -p magumu_run_controller --test task_publication
cargo test -p magumu_run_controller --test context_materialization
cargo test -p magumu_run_controller --test collaboration_retry
cargo test -p magumu_run_controller --test mail_delivery
cargo test -p magumu_run_controller --test btw_reuse
cargo test -p magumu_run_controller --test typed_protocol --test page_wire
```

测试使用临时 Journal、本地回环模型和隔离凭据。旧租约、迟到或重复候选、父子取消、
写盘故障以及重启恢复均需保留行为断言。命令仅表示验证入口，结果以实际运行记录为准。
