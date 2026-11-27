# 共享工具展示实现

包名 `magumu_tool_presenter`，只读工具投影、接口及 Document 协议的唯一源码，不依赖 TUI、Desktop、窗口或绘制主题

- `ToolPresenter` 通过 `Component(portable)` 声明完整组件，生成唯一 `ToolPresenterInputs` 和 `ToolPresenterClient`；输入为空，不启动任务或初始化计算线程
- 工厂和 prepare 只描述组件；激活构造实例自有着色缓存，实际 `project` 才接受计算工作
- 内置/FFI 调用共用同一个 project 方法及 defaults 投影；TUI 原生快路径使用 `project_document`，保持历史原生预算，不将整份历史限成 RPC 单批载荷
- `Document` 的稳定名义身份保持 `ui.document/v2` 等原协议；宿主侧结构、样式、载荷校验及原生窗口转换仍在 TUI 的扩展 trait 中
- 计算不依赖模块私有 Tokio runtime；结果通过 Mutex/Waker 传递，不在宿主线程 poll Tokio oneshot。Unix 使用 pthread 创建/join，避免 std spawn hooks 在宿主线程登记模块 TLS 析构器；其他平台隔离使用 std 线程。每个调用拥有可 join 的工作线程，每个映像最多四个在途计算，取消与完成前均排空线程，禁止留下跨卸载的线程
- 组件的 grammar/query/结果缓存归实例所有；退役释放缓存。供 TUI Markdown/原生快路径使用的进程级缓存不由组件方法初始化
- `fs.read` 仅着色已返回正文，`fs.patch` 仅比较已接受参数，`process.exec` 仅显示已返回输出，不重新读文件或执行命令
- 接口请求保持 version=2；输出保留 8MiB 预算；控制字符替换为 U+FFFD，不能删掉原字符而改变显示坐标
- 所有公开项及生成项受 `deny(missing_docs)`；源码文档使用中文

验证：`cargo test -p magumu_tool_presenter -p magumu_tui`、`cargo clippy -p magumu_tool_presenter -p magumu_tui --all-targets -- -D warnings`
