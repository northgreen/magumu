# MCP 纯协议

本 crate 只拥有严格配置、声明、资源与提示词 DTO、稳定身份及生成管理合同，
禁止加入 rmcp、OAuth SDK、网络或子进程实现

Schema 导出和配置检查不得初始化客户端、获取令牌或启动服务器。
凭据保持环境变量引用，协议文档与实际默认行为由同一声明派生。

`service::Management` 唯一声明 `app.mcp` 管理客户端合同，宿主使用生成客户端
和 `interface_id()`，禁止手写版本字符串。`service::Inputs` 拥有模块输入 Shape；
其中 Settings 数据只在边界转换为严格配置，已知工具和材料沿原类型传递

`Request` 只对可信管理面开放，模型工具只持有原 Tools 冻结的 Invocation。
组批准、角色、任务 ceiling、费用和 Journal 权威全部保留在原宿主

集成测试 `tests/external.rs` 仅链接本协议、原 agent 和 ABI 加载器，作为先编译
的固定宿主；后编译 DLL 通过显式测试路径加载。测试路径只用于隔离验收，正式
宿主只能使用实际可执行文件邻接的官方发行目录
