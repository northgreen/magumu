# Slash 参数补全

命令名和参数使用同一候选菜单。补全只修改草稿，不执行命令、申请授权或调用模型。

## 使用

斜杠候选按命令名和说明分列，列宽随当前浮层调整。
`Alt+x` 或 `F9` 打开的 Action 面板采用更深的主题背景，
顶部使用带边框的单行输入框，下方显示命令候选和说明；所有窗口宽度均采用上下布局。
输入焦点和 Tab／Enter／Esc 的执行规则沿用命令面板契约。

- 命令名：Tab 或 Enter 填入命令，不执行
- 参数：默认没有主动选择，Enter 正常提交；Tab 接受当前候选
- 使用 ↑↓ 主动选择参数后，Enter 只填入；再次 Enter 才执行
- Esc 隐藏当前草稿的菜单，保留输入；修改文本或光标后恢复候选
- 光标位于中间时，替换整个当前参数，保留其后的参数和空白

命令名按精确、前缀、词边界缩写、子序列依次排序；同分保持目录顺序。
例如 `/mdl` 可补为 `/model`，`/ctxf` 可补为 `/ctx-flush`。
命中字符使用粗体下划线，接受后写入规范名称，执行解析仍要求完整命令名。
子命令的 Literal 和 Enum 类型显式启用同一匹配；实体和动态参数保留前缀匹配，
路径继续使用路径目录语义，正则与 RawTail 正文保持原文。

例如 `/model de`、`/theme select mo`、`/yolo --agent `、
`/approve --workspace remove ` 都能提供对应的候选。

含空格或引号的候选由宿主引用；中文、emoji 与 Windows 路径反斜杠保留。
普通消息中的 `@` 路径也使用相同的参数范围和路径目录。

## 声明

`SlashCommand.syntax` 是参数的正式描述，`usage` 必须由 `syntax.usage()` 生成。
注册时校验分支、参数身份、选项、互斥组及预算，不从人类说明反推语法。

```rust,ignore
let syntax = CommandSyntax::sequence(vec![
    ArgumentSpec::required(
        "VALUE",
        ArgumentKind::Entity(Entity::Custom("own.values".into())),
    ),
]);
```

基础值域包括字面量、枚举、整数、普通文本、实体和路径。
每个 Route 显式声明选项位置：Prefix、Suffix 或 Anywhere。
Suffix 的选项一旦开始，就不能再回填省略的位置参数。
无值选项与普通参数一样，在执行时拒绝未闭合引号；补全允许未闭合引号。

`RawTail` 保留从正文起点到输入末尾的原始字节，不解释引号、反斜杠或选项。
跟在字面量 `--` 后时，只吃掉一个分隔字符，其余空白属于正文；
因此 `/inspect context --   code` 中的两个前导空格会保留。
普通原始尾部从首个非空白字符开始，符合 `/approve` 正则的现有语义。

执行仍由处理器实时检查角色、状态、权限、revision 和 lease。
候选不构成授权；执行时实体是否存在仍需另行确认。

## 动态来源

宿主内置来源覆盖模型、角色、agent、任务、交互、批准规则、工具、
窗口和 Buffer。模型名来自独立只读目录，不从接口名称或现有 agent 猜测。
主题与高亮组由主题组件提供，模块名由组件管理器提供。
先匹配前缀再限制候选数量，不能让较大目录后半部分永久不可补全。

路径候选只读取目录元数据，不读取文件内容；限制扫描条目、结果数量、
字节数和时间。工作区附件禁止越界；管理命令保留其原有 cwd 路径语义。
公共命令不能仅凭 Path 声明取得宿主文件系统能力。

`PathBase::Configuration` 由命令自己的补全器解释配置来源目录，
必须通过 `register_completed` 同时注册自有补全器。宿主不猜配置路径、
不替普通扩展访问磁盘；目录值附平台路径分隔符，接受后可以继续补子项。

## 扩展契约

`ui.commands/v3` 同时管理语法、handler 和可选的参数提供者。
`register_completed` 原子注册三者，提供者必须与注册者同 owner，
退役后原注册 generation 失效。

参数提供者实现 `ui.argument_completer/v1::complete(CompleteInput)`，
返回结构化 `Result<Vec<CompleteValue>>`。请求只包含参数身份、前缀和普通前置参数，
不会把整个草稿、其他命令的候选或业务 Snapshot 交给扩展。

候选只返回 revision、语义值、label 和 description，不返回替换范围或执行能力。
宿主重新定位当前参数，校验控制符、重复值、100 项和 64KiB 结果预算，
再生成单参数 TextEdit。参数提供者等待预算为 100ms，失败不会修改草稿。
已被 core 接受的调用仍受正常排空约束；超时不意味着可以强制卸载代码。

Rust 示例与安全回归：`tests/argument_completion/extensions.rs`

Lua 示例：`tests/argument_completion/fixtures/complete.lua`

原生晚编译示例：`../app/tests/fixtures/component_module.rs`

## 调度与失效

普通文字与静态枚举只做本地计算。动态候选在后台查询，至多一个排队查询，
同一草稿结果短期缓存；失败也负缓存，不按绘制帧反复访问失败来源。
接受前重新查询动态来源，比较值及 revision，并检查原窗口、Buffer、草稿修订、
光标、命令 generation、agent 与工作区。切换目标后迟到结果丢弃。

关闭界面时先排空查询，再退役命令目录，避免查询持有依赖租约阻止目录清理。
每个 Window 保存独立的菜单选择，多个窗口共享 Buffer 不共享菜单光标。
