# MCP 协议边缘

`magumu_mcp`拥有协议会话，不拥有agent状态、工具权限或资源预算。

stdio通过官方Transport SPI传递SDK消息类型；帧边缘最多16MiB，坏JSON、
错误Shape或超大行立即关闭，防止SDK默认忽略坏行后请求悬挂。部分帧缓冲
跨receive取消保留，发送/业务取消仍走官方SDK，不重放工具。
宿主验证信任与授权后才可建立连接；发现的服务器指令作为外部数据处理。
SDK内部使用JSON-RPC，仅限协议边界，宿主组件之间继续传递结构化值。

逐次调用沿用SDK取消通知，不自动重试可能产生副作用的工具。
默认客户端没有sampling、elicitation、roots等反向能力，额外能力需要明确授权。

`bridge.rs`只接收宿主Tools和AttachmentStore；候选显式approve后注册，角色
白名单与任务上限保持原权威。工具名使用服务器和远端真实名的稳定摘要，
完整名称留在映射与描述中。未知Schema约束或外部引用必须拒绝，禁止删约束。

`component.rs`安装app.mcp/v1管理门面，登记维护任务和会话关闭回执。
listChanged先使旧批准失效，再按通知刷新候选；未变化项目保持generation。
清理先唤醒维护任务的取消等待，撤回注册，再关闭真实会话；端点归零须实测。

用户格式与命令见`../app/MCP.md`；配置Schema由Settings所有者派生。

HTTP传输和协议生命周期分别配置，禁止404恢复后重放工具。OAuth采用官方
PKCE/授权码/refresh，Transport逐发送取token，不使用SDK默认401重放包装。
授权URL仅给可信用户，回环任务归MCP owner，根关闭与logout排空listener/state。
FileStore在Unix以0700/0600和原子替换保护token，刷新锁覆盖读/兑换/保存。

audit.rs是有界Send→LocalSet端口，继续调用唯一network.audit组件，不标记Rc为
Send。audit_client.rs转交全部官方SDK限额，POST/GET/SSE/DELETE分别拥有回执。
SDK隐藏的原HTTP状态或字节保持未知，禁止从序列化结果伪造网络计数。
能力候选登记在服务器长寿命scope，批准只经可信Coordinator/Journal；角色与
任务上限沿用原权威，listChanged改变成员时撤回旧组批准。
