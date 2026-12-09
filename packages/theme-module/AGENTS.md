# 官方主题模块

本包以 `OfficialThemes` 完整组件工厂提供官方扩展主题，资源位于 `resources/`。
宿主内置 `frappe` 作为默认与退役回退；本包激活时先生成全部定义，再通过注入的
`ThemeRegistryClient` 向 `ui.theme_registry/v1` 注册 `latte/mocha/macchiato/legacy`。
注册按真实调用上下文执行，撤销回执由宿主随初始化失败或组件退役回收。

`ThemeDefinitions` 的 `ui.theme_definitions/v1.themes()` 用于静态定义导出与官方
装配身份；用户列表、补全与选择统一读取宿主 Appearance 注册表。
工厂输入身份为 `ui.official_themes.inputs/v1`，依赖与导出由组件宏声明生成。

注册名称须为1～128字节 ASCII 字母、数字或 `_.-`；`frappe`、`provider` 为保留名。
宿主先完整编译定义，再登记独立 token；旧回执只撤销原 token 对应的注册。
当前主题退役时，宿主保留用户覆盖和颜色模式，编译 Frappe 后复核 token 与
revision，再原子提交回退。编译期间的新选择由 CAS 复核保护。

官方 Catppuccin 色表固定为 v1.8.0，共用宿主 `theme_from_palette` 语义映射；
`legacy` 定义位于 `src/legacy.rs`。内容组件负责声明高亮组，主题负责赋值。
新增主题须覆盖注册名称、颜色有效性、实际组件调用及退役清理，验证入口见
[主题指南](../../doc/dev/tui/THEMES.org)。
