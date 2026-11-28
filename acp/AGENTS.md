# ACP 连接边界

`magumu_acp`使用官方agent-client-protocol 5.6.1及其固定schema1.22.0，稳定v1，未启用预览v2。首发stdio；SDK负责真实JSON-RPC请求表、类型和分派

`component.rs`通过Component与生成ProviderClient进入现有Application，`agent.acp_provider/v1`为可信宿主入口。`bridge.rs`仅把Send回调转交LocalSet内的既有Client，禁止在这里新建Actor或Application。SDK传入请求的dispatch回调必须迅速返回；长Prompt通过connection.spawn运行，确保permission响应与session/cancel继续分派

`provider.rs`持有连接内会话表，只接受可信workspace根之内的规范cwd，最多64会话；loadSession、客户端文件/终端回调、MCP与远端mode/model变更均未协商。`prompt.rs`创建真实Task，复用Run/Journal/权限/工具；终态等待durable_snapshot。图片导入既有AttachmentStore，音频与resource拒绝。连接断开先取消会话，再等待真实Agent.current清空。`transport.rs`在SDK解码之前限制单行16MiB

测试使用官方SDK对端和ScriptedModel，包含真实工具与Journal重开；付费模型禁止用于协议测试。跨平台进程和真实PTY验收应独立记录，不能从内存Channel测试推定
