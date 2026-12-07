# ACP 动态实现

`magumu_acp_module`是cdylib，使用官方agent-client-protocol 5.6.1和稳定v1。
协议解析、请求表、SDK客户端和服务端只位于本模块；禁止手造JSON-RPC替代官方类型。
入口export_async_module在库内专属线程创建Tokio reactor/LocalSet，跨ABI只传拥有型值。
这里没有业务Application、Actor或Journal，所有任务通过宿主CoordinatorSession
内部入口使用agent.acp/v2，协调器连接能力为module_coordinator_session/v2；
宿主及动态库须同步构建Command v9、Snapshot v6及其完整契约。

`lib.rs`的组件只装配共享调用表，图片导入依赖原module_attachments/v2。
外部Run图片由宿主从同一受管owner读取为typed Bytes后传入；模块只在ACP边缘
编码，不发现宿主附件目录或持有AttachmentStore。
`io.rs`把SDK本地双工管道转为acp_transport/v1有界Bytes交换。
同次ABI请求只有一个Host恢复槽；io、协调器及observer共用Lane，宿主调用必须短时。
SDK回调经有界通道转交`bridge.rs`和`remote.rs`，禁止从spawn_local直接调用宿主。
权限future按ABI每次Resume内联轮询；FuturesUnordered依赖waker不能替代该轮询。
连接结束时仍要并发轮询观察泵及finish，避免丢下占有Lane的已接受HostCall

服务端保留连接内会话表、可信规范cwd根、最多64会话及真实Task/Run/权限流程。
长Prompt通过SDK连接spawn让permission与session/cancel继续分派。
`prompt.rs`只经宿主图片导入、命令、快照和durable确认，不读写附件目录

外部Agent客户端消费原execution_observer/v2及推送StopSignal取消。
图片字节由可信宿主从原Run的ImageRef读取后显式传入；模块不打开全局附件目录。
远端工具保留remote_reported标记；permission只用固定acp.bridge及宿主实时授权。
取消先排空permission cancelled响应，再发送session/cancel，最多等2秒后由宿主回收进程。
错误先drop协议驱动，再排空事件；保留部分正文，禁止重放Prompt
