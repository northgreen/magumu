# 工具展示器动态模块

编译：

```sh
cargo build -p magumu_tool_presenter_module
```

产物为 `libmagumu_tool_presenter_module.so`、`libmagumu_tool_presenter_module.dylib` 或 `magumu_tool_presenter_module.dll`，由现有原生模块加载器及完整组件工厂装配

业务源码统一位于 `../tool-presenter/`；模块不链接整个 TUI，也不创建自己的 Application 或 Tokio runtime
