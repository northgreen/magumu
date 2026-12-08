# 可选模块宿主能力

这些组件只在可信组合根显式安装，保留原 Application、Actor、Tools、附件、权限与 Journal 权威；模块输入不得携带宿主私有句柄

ACP 协调器及连接 session 使用 `module_coordinator/v2` 与
`module_coordinator_session/v2`，方法类型表携带 Command v9 和 Snapshot v6。
内部 ACP 入口为 `agent.acp/v2`；DTO Shape 变化需同步核对引用能力和动态库。

- `tools`：类型化 ToolCallback、Invocation、ToolOutput 与 ToolControl。真实执行走原 Schema/代次/锁/实时授权链；ToolControl 进度受原通道背压，完成会唤醒取消观察，迟到进度返回 Closed
- `tool_session`：组件 initialize 中取得 ToolRegistry.open 的回执，后续动态注册跨短命管理 scope 存活；显式 revoke 只撤销精确代次，session.close/父组件清理撤销全部注册。登记先进入 session 再 await，防止并发关闭漏掉已接收注册。Ticket 按 Registration.generation 匹配，禁止并发同名替换偷换回执身份。ToolRegistry.register 便利入口仍归直接 caller scope
- `attachments`：module_attachments/v2提供宿主指定AttachmentStore的图片
  import和read(ImageRef)，没有任意路径、目录枚举或GC权限。core调用域授予
  可信协议边缘能力；ACP只读取真实Run的显式用户图片引用。import保持原
  字节/像素/格式和总配额校验；read返回typed Bytes，保留大小、SHA-256和
  图片描述复核及原错误类型。磁盘读写位于宿主blocking任务，同一owner配置
  和生命周期跨调用保持，裸存储留在宿主
- `audit`：转交原 network.audit，begin 回执保留真实 caller，未 finish 时仍为 Interrupted；已知 Start/Progress/Correlation/Failure 保持类型。Meter 默认实例只是模块本地计数器，progress 返回计数快照，无宿主句柄
- `audit_session`：initialize 通过 Audit.open 取得组件拥有的持久容器；每次
  begin 单独持有原 network.audit scope，finish 保存终态后立即关闭 scope。
  短命请求结束无法提前终结记录，完成记录及时归还准入配额；capture/finish
  只能访问本 session 的在途 id。父回执关闭遗留 scope，保留 Interrupted
- `capabilities`：只登记和查看候选组，批准、角色变更及持久化确认留在可信 Actor；直接 register 回执属于真实 caller scope
- `coordinator`：仅授予可信 ACP provider 的原 Client 代理，拒绝跨 Application 安装。普通模型/工具不得获得此能力
- `coordinator_session`：组件初始化时取得连接能力；close 先唤醒快照等待，再取消并排空本连接创建的 Agent。接受命令与关闭串行，防止 late CreateAgent 泄漏。协议 broker 退出必须先 close，再等待任务；父回执兜底只负责原宿主回收。Actor 已结束时只接受 Client.shutdown_result 的原始最终回执，保留关闭错误，不能把 Interrupted 当作干净完成
- `execution`：完整外部 Agent Provider 的 typed 对象适配到原 execution/v2 目录；观察对象使用 execution_observer/v2，文字/报告/权限回调只作用于真实 Run
- `cancellation`：模块发布 StopSignal，工具/执行观察者的 subscribe_cancel 立即返回；真实取消通过独立受管回调唤醒模块局部令牌，清理回执唤醒并 join 观察任务。完成信号优先于取消，防止正常完成后向退役 caller 发起迟到回调；已经接收的工作仍由原 core 排空。禁止让长时 cancelled HostCall 占住同请求通道后再等待进度/审计

portable client 每次入口必须绑定当前 CallContext；ABI Host 通道属于本次请求，禁止后台任务借用已经返回的旧请求调用宿主。长期运行传输先发取消、排空工作、close 连接域，再结束拥有者。禁止在模块创建第二 Application/core Runtime

需要 Tokio IO 的动态库使用 composition_native::export_async_module，由模块自身 Tokio 副本在专用线程提供 reactor/LocalSet。Module、Host、Rc 和 future 从创建到析构保持同线程；跨线程只有拥有型 ABI 字节。生产仍使用宿主 isolated loader；模块线程退出并 join 包含 TLS 析构，之后才卸载映像。tokio::io::stdin 的 blocking read 必须由协议边缘改为可唤醒的受管传输，避免静默 stdin 持有模块 blocking 线程

SDK HostCall 保存真实等待者 Waker，Resume 写入回复后唤醒 LocalSet 子任务；
后台 pump 的 await 无需依赖手工重复轮询子任务。长调用须由组合根在冻结
组件图之前显式停止并 join，禁止依靠尚被在途调用阻塞的 undo 发起停止

公开 DTO 的 PortableValue 证明沿 `packages/session-api/src/protocol/` 的真实 Wire DTO 递归检查；JSON 业务字段仍明确映射 Data，路径仍为 PathValue。运行私有 Actor、通道和执行器句柄由 run-controller 持有。增加证明须保持协议身份、字段、Shape、指纹和已知对象类型

针对性验证位于 `packages/run-controller/tests/module_capabilities.rs` 与 `packages/compat-native/tests/async_io.rs`；固定宿主后独立编译真实 DLL，同源组件比较完整依赖/导出。回归检查回调、图片、网络记录、撤销、父关闭、实例归零、冻结映像删除和 Linux 映射卸载。其他平台验证须记录实际执行结果
