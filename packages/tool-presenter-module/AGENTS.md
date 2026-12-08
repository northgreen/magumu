# 工具展示器薄动态模块

包名 `magumu_tool_presenter_module`，产物为平台 cdylib。
入口以本目录的v2外围组件发布稳定C ABI工厂；请求在wire中转换为中立展示值，
着色与排版委托共享展示核心及Highlighter。

`wire.rs`同时供TUI旧v2门面使用。Rust调用者持有当前ToolExecution，
ComponentValue委托session-api拥有的ToolExecution1/Error8固定协议。
新错误无法表达时拒绝旧接口编码，宿主保留原记录并使用后备展示。
0376d3ac完整合同、请求、装配与登记指纹以原冻结fixture校验。

禁止在此复制业务投影、接口、依赖或装配字段；不要依赖整个 magumu_tui。初始化由宿主激活组件时执行，加载映像和读取工厂描述不启动线程或业务任务

`#![deny(missing_docs)]` 同样约束导出入口。真实晚编译、固定宿主、生成客户端对照及 Desktop 卡片/详情验收位于 `packages/tui/tests/tool_presenters/dual.rs`
