# ACP v1 无界面入口

截至2026年，magumu通过官方Rust SDK 5.6.1提供稳定ACP v1 stdio服务端

```sh
magumu --acp-stdio --workspace /可信项目 --config /用户配置.json
```

标准输出仅传送协议，诊断沿原日志路径。`--memory`关闭历史持久化；正常启动沿原Journal保存真实Agent、Task、Run和会话。客户端每次session/new创建独立Agent，cwd必须位于启动workspace之内；另一个连接的session ID无法接管当前会话。当前未发布loadSession能力，重启后应创建新协议会话

支持文字、图片Prompt，文字增量、工具状态及原始结构结果，人工授权和session/cancel。图片使用既有受限附件存储。授权仅接受声明的allow_once或reject_once；未知回答拒绝。取消命令先唤醒授权等待，再请求取消真实Run，协议Prompt结束等待工具收尾及Journal确认

当前未声明客户端文件/终端回调、MCP服务器、音频、资源引用、模式切换或会话模型切换。任意问题交互缺少稳定ACP v1映射时取消当前任务。宿主配置中的模型、角色、权限与公共运行规范保持生效

外部Agent客户端后端尚未实现。本入口当前的合同证据来自官方Rust SDK独立对端与真实Coordinator、fs.read、拒绝/取消、Journal重开和端点回收测试；真实stdio进程与其他语言对端仍需独立验收
