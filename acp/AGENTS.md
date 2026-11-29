# ACP连接边界

`magumu_acp`使用官方SDK5.6.1及固定schema1.22.0，稳定v1，未启用预览v2。
stdio协议类型、请求表和分派由SDK负责，禁止手造JSON-RPC替代官方类型

`component.rs`通过Component及生成ProviderClient进入当前Application；
`agent.acp_provider/v1`为可信宿主入口。`bridge.rs`仅将Send回调转交LocalSet的
既有Client，禁止创建第二Actor或Application。SDK dispatch回调必须快速返回；
长Prompt通过connection.spawn运行，让permission响应及session/cancel继续分派

`provider.rs`持连接内会话表，只接受可信workspace后代的规范cwd，最多64会话。
未协商loadSession、fs/terminal回调及MCP。`prompt.rs`创建真实Task，复用Run、
Journal、权限和工具；终态等待durable_snapshot。图片进入AttachmentStore。
连接断开先取消会话，再等待真实Agent.current清空

`backend.rs`将完整外部Agent安装为agent.execution/v1，不注册Model。每个Run
持受信argv进程和新外部会话；历史作为用户层数据传送，宿主Journal保持权威。
env_clear后只注入显式环境引用。原资源组件登记真实子进程，回收使用
external_child回执的reap提交终态CPU和释放责任，不能只调用Child.wait。
回执沿core cleanup上下文核销，执行组件显式依赖资源权威；装配必须等待Client就绪

`remote.rs`运行官方客户端；SDK Send handler与本地生成ObserverClient之间用
有界事件通道。`callbacks.rs`确保所有permission cancelled回答先于session/cancel。
协议驱动完成后必须drop其future再排空事件，防止错误路径保留发送端造成关闭环。
SDK notification handler返回Err可能仅成为诊断，安全故障必须显式通知本地泵退出

权限只使用acp.bridge固定身份，provider/kind/raw_input沿实时Policy及原lease复核。
角色默认无该工具，外部title/name不映射本地能力。远端工具明确remote_reported。
fs/terminal回调未公布能力，未实现的请求默认拒绝。程序本身IO不属于OS沙箱

`transport.rs`在SDK解析前限制16MiB帧；外部stdout还通过官方RawJsonRpcMessage
验证信封。Prompt断线不重放。取消等待2秒后终止并回收所拥有进程树，随后Run收尾

测试仅使用临时目录、回环HTTP、独立stdio假Agent和官方SDK，禁止真实付费模型。
真实进程互通见app/tests/acp_stdio.rs，Linux终端见app/tests/pty_acp.py。
Windows/macOS没有实机证据，跨平台声明须保持该限制
