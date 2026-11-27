# 工具展示器薄动态模块

包名 `magumu_tool_presenter_module`，产物为平台 cdylib。唯一职责是调用 `Module::from_component::<magumu_tool_presenter::ToolPresenter>()` 并发布稳定 C ABI 入口

禁止在此复制业务投影、接口、依赖或装配字段；不要依赖整个 magumu_tui。初始化由宿主激活组件时执行，加载映像和读取工厂描述不启动线程或业务任务

`#![deny(missing_docs)]` 同样约束导出入口。真实晚编译、固定宿主、生成客户端对照及 Desktop 卡片/详情验收位于 `tui/tests/tool_presenters/dual.rs`
