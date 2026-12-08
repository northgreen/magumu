# 只读工具展示器

将工具已接受的参数与结果转换为语义 Document，支持文件阅读着色、连续区补丁差异、命令 stdout/stderr 和通用结构化结果

内置安装：

```rust
app.install::<magumu_tool_presenter::ToolPresenter>(
    magumu_tool_presenter::ToolPresenterInputs {},
).await?;
```

FFI 薄模块位于 `../tool-presenter-module/`，通过现有受管组件工厂装配。两种部署共用 `ui.tool_presenter/v2` 和同一生成客户端；展示绑定仍须获得宿主签发的只读工具能力并向 TUI 展示目录注册

展示器不重新读取文件或执行命令亦或修改工具终态以及授权和原始结果。请求版本必须为 2，文档传输最多 8MiB；非法请求、超预算或计算容量已满返回 `InvalidOperation`
