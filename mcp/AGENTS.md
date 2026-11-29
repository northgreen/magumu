# MCP 协议边缘

`magumu_mcp`拥有协议会话，不拥有agent状态、工具权限或资源预算。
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
