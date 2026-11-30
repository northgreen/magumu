# 官方 MCP 动态模块

`magumu_mcp_module` 是 `cdylib` 薄入口，使用
`composition_native::export_async_module!` 在库内专属线程创建 Tokio reactor
和 LocalSet，业务委托 `magumu_mcp::external::Mcp`

普通宿主只依赖 `magumu_mcp_protocol`。SDK、stdio、HTTP、OAuth、工具发现和
结果转换只链接到本模块，发行清单需将其与宿主一起提供。运行时从实际可执行
文件邻接的官方清单解析，不读取项目同名文件或环境变量指定的模块后备

模块组件注入工具、候选、附件和审计能力。初始化打开宿主持久 session；拥有型
DTO 和 ServiceRef 经固定 ABI 传递。禁止新建 Application、Actor、权限或
Journal，禁止把 Rc、裸资源、Tokio future 传过 ABI

管理和审计使用两条独立在途 pump 请求。网络 Send 任务通过有界通道提交审计，
每次 begin/finish 调用串行使用审计 pump 当前上下文。原 ApplicationRoot 必须
先调用 `app::mcp::Runtime::close`，等待两条 pump、传输、审计和代码租约排空，
再调用 `Application::shutdown`。禁止把持久长调用留到 core 冻结后的 undo 阶段

`mcp-protocol/tests/external.rs` 是纯协议固定宿主，需先编译并复制该二进制，
再独立编译本 DLL，以 `MCP_MODULE_PATH` 指向隔离安装目录中的模块运行
`--ignored --nocapture`。测试覆盖八轮真实 stdio、HTTP、OAuth、原 Actor 模型
工具循环、字段拒绝、目录撤权和物理卸载，宿主不得链接 rmcp 或 MCP 实现
