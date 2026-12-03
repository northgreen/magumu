# TUI结构化协议

固定业务接口使用`ComponentValue`直接传递Record/Variant/List/Map，契约主版本按方法及返回能力独立演进，见下表。同进程调用不构造JSON封包；原生动态库由compat-native统一编码二进制ABI，不传Rust内存布局

## 接口与返回值

| 接口 | 结构化方法 |
|---|---|
| `ui.input/v2` | `dispatch(InputAction) -> Result<InputReply, AgentError>` |
| `ui.desktop_control/v2` | dispatch、布局快照、定向命令；commands_changed直接接名称和代次 |
| `ui.agent_bridge/v2` | Command、Snapshot、Event直接沿agent类型化接口传递 |
| `ui.desktop/v3` | attach返回`ui.buffer/v3`能力，detach保留原清理责任 |
| `ui.buffer/v3` | document接Document、keymap接Config；update/edit仍是实际文本 |
| `ui.window/v3` | viewport返回Viewport；float、set_viewport、split分别接FloatPlacement、Viewport、WindowSplit；options/set_options读写WindowOptions |
| `ui.surface/v2` | commit接Batch，返回新树revision |
| `ui.image_import/v1` | present接自有Buffer键、expected revision、编码bytes和来源标签；返回新revision与agent.image_ref |
| `ui.actions/v3` | register接Descriptor v3；snapshot返回描述列表 |
| `ui.action_handler/v2` | invoke接Invocation，返回有界提示文本 |
| `ui.commands/v3` | register/register_completed原子登记SlashCommand.syntax、handler与可选Completer；complete只返回当前参数的值；snapshot返回命令列表 |
| `ui.command_control/v3` | 注册可信命令及自有Completer，execute接Invocation并返回Result<Execution, AgentError> |
| `ui.command_handler/v2` | invoke接Invocation并返回Result<Execution, AgentError> |
| `ui.keymaps/v2` | snapshot返回Config，用户文件为严格无版本JSON |
| `ui.editor/v2` | key接EditorRequest，返回Result<EditorReply, AgentError> |
| `ui.completion/v3` | filter接包含v3命令描述的Request，只返回原目录内的Choice引用 |
| `ui.content_类别/v2` | project接ContentRequest和只读ContentSource，返回Option<Document> |
| `ui.content_source/v2` | read接Read，返回Result<ReadReply, AgentError> |
| `ui.highlights/v2` | declare接Vec<Declaration>；snapshot返回声明及未赋值组 |
| `ui.theme/v2` | snapshot返回ThemeSnapshot |
| `ui.theme_control/v2` | replace接expected revision和Theme |
| `ui.theme_provider/v2` | snapshot直接返回Theme |
| `ui.theme_control/v3` | list/snapshot返回描述；select/configure/reload返回Result<u64, ThemeFailure>，可信管理能力 |
| `ui.theme_provider/v3` | revision返回u64，snapshot返回ProviderSnapshot（revision与Theme） |
| `ui.theme_registry/v1` | portable注册门面；register(name, Theme)返回CallEffect<()>，list返回frappe与当前有效注册名称 |
| `ui.theme_definitions/v1` | portable静态模块导出；themes返回Vec<ThemeDefinition>，同时作为官方主题装配身份 |
| `ui.tool_presenters/v2` | register接Registration、只读工具绑定和展示器能力 |
| `ui.tool_presenter/v2` | project接Request，直接返回Document |
| `ui.tool_binding_名称十六进制_代次/v2` | describe直接返回ToolSpec，无execute能力 |

表中Result是业务结果；生成客户端仍在外层返回`composition_compat::Result`表示契约、解码、失活和调用关闭等桥接错误。注册方法继续返回TypedEffect，输出失败不能丢失撤销回执

`ui.terminal/v2`增加受管剪贴板写入及鼠标捕获切换，接口指纹随方法集升级。
`ui.workspace/v1`、`ui.providers/v1`和`ui.builtin_commands/v1`保持原形状。
这些内部接口版本与无版本用户配置、动作公开version、ABI_VERSION各自独立。

## DTO与开放数据

`ui.action.descriptor/v3`增加面向用户的name与scope（global/window/agent），
稳定id、公开version和参数Shape继续校验。`ui.action_handler/v2`的invoke
输入仍为原Invocation；返回有界提示文本。目录版本与handler方法版本独立演进。
全局Action面板只筛选global范围，Action失败进入统一通知。
Window的显式buffer tabs与逐内容视口归原Window管理；隐藏页签也计入Buffer引用，
切换保存合法选择并清除拖动捕获，关闭最后一个终端引用由宿主等待会话回收。

桌面快照使用 `ui.desktop.snapshot/v3`、`ui.window.snapshot/v3` 和
`ui.tab.snapshot/v3`。WindowSnapshot.tabs 列出全部布局引用，空数组表示未挂载；
buffers 列出当前及后台内容引用，buffer 标识当前内容。TabSnapshot.windows 中的
`ui.tab.window_snapshot/v1` 保存 Window 身份和本页 floating，focused 保存本页
焦点；桌面 active 与 focused 表示活动布局和当前合法焦点。共享 Window 的内容
绑定与逐 Buffer 视图跨 Tab 共享，布局形态和成员归对应 Tab。

`ui.window.options/v1`含必填bool字段border/title/separator和
`ui.window.backdrop/v1`枚举None/Dim。options/set_options仅操作原Window，
保留Authority、owner与Buffer绑定校验。border开启占四周一格；关闭时title
开启占首行；正文统一由Window::content_rect计算。separator只作用平铺树，
两侧均启用时占一格，Backdrop只合成本帧低层单元格，不获得模态输入权限

Window返回能力升级为v3，返回Window的Buffer和返回Buffer的Desktop一并升级v3；
其余未变化DTO（Viewport、FloatPlacement等）保留各自v2稳定身份。
旧v2接口名没有兼容别名。宿主指令页窄接口为application.instruction_inspector/v1，
inspect(bool reload)返回双层Result，读清单和原子发布仍归宿主来源组件。
application命名空间沿用已有管理权限限制，普通扩展无法直接取得重载能力

DTO均声明显式稳定名义身份，例如`ui.document/v2`、`ui.scene.batch/v2`、`ui.input.action/v2`，不依赖Rust模块路径。缺字段、多字段、错误名义身份与未知枚举分支明确拒绝，Serde默认值不会成为组件协议的隐式补字段机制

ThemeSettings/ThemeStatus/ColorMode使用独立稳定v1 DTO身份；ThemeDefinition为ui.theme.definition/v1，含name与完整拥有型Theme。ThemeSettings默认frappe；ui.theme_registry/v1与受限ui.theme_control/v3共享Appearance中的注册表，UI列表、补全与选择读取这一权威。ui.theme_definitions/v1承担静态定义导出与装配身份。两代provider快照保留，ProviderSnapshot使用ui.theme.provider_snapshot/v3，provider模式并存时优先v3。完整覆盖/刷新/授权规则见[THEMES.md](THEMES.md)。DocumentStyle的foreground/background仅保留空协议槽，任何非空值在文档校验拒绝；原生旧适配只转换为语义用途组

Crossterm键码、媒体键、修饰键、Press/Repeat/Release和鼠标事件有独立协议枚举。Unicode键以有效码点传递；修饰键与锁定状态使用具名布尔字段，不传第三方位标记布局。框架ID和几何类型有稳定的名义协议；usize在边界按受范围检查的u64转换。编辑器工作区使用agent的无损PathValue

动作参数、键位args与节点arguments使用不携带能力的严格JSON数据树子集，直接递归映射到Data/Value。精确整数与有限浮点、64层深度限制保留，Object/Handle/Record/Variant不能冒充开放参数，Bytes不隐式转数组。固定字段不会降为开放Map，参数Schema仍逐调用验证

Read.section为Agents/Tasks/Inbox/Messages/Run枚举；ReadReply具有对应结构化分支。先分页再转换，单次结果保持8MiB预算。ContentRequest带BufferKind和可选ToolRef，详情绑定固定run/call，不把它们藏在query字符串

## 生命周期与快路径

主题注册经宿主调用通道取得active_context并pin活跃调用者，完整编译通过后登记独立token，CallEffect撤销回执由宿主绑定调用组件生命周期。官方theme-module初始化注册latte/mocha/macchiato/legacy，frappe/provider为保留名。初始化失败或组件退役回收原回执；撤销按原token匹配。当前注册主题退役时保留overrides和color_mode，编译宿主frappe并复核token/revision，再原子撤销与提交回退；并发版本变化重新观察当前状态。普通选择与configure同样在编译后复核注册token和expected revision，CAS冲突返回RevisionConflict。

ImageImport与Desktop共享代码owner及候选发布屏障，普通组件须显式获得该能力。
present只接受自身编码字节，没有按引用/路径读取Store的入口；导入在计算池执行，
提交前重新pin原owner并复核Buffer版本。内部NativeBlock才可携带可信图片引用，
公开Document、Scene、Surface与ToolPresenter固定shape保持原主版本。

Authority、代码owner、原签发者、Buffer/Window/Scene身份与revision检查不变。节点动作还固定原handler和公开版本，后台准备后再次复核，不能把迟到调用重定向给同名新提供者

公共命令处理器只允许Execution::Notice；伪造Execution::Builtin会被拒绝，提示文本即使长得像命令JSON也只是文本

内置内容仍通过原core租约与一次性NativeSlot交付拥有型文档，不把每次滚动改为整份Document转换。只有真实槽中取得原owner的原生结果时，project的None才有效；外部提供者必须返回Some(Document)，不能伪造空交付。换主题只paint，保留解析和布局缓存

## 保留JSON的用途

- 用户配置文件、角色与工具定义文件

通用契约自省也直接返回结构化 Contract；Lua 的 describe/object 交换带类型标记的表，不再把契约编码成 JSON 字符串。显式 json_encode/json_decode 仅用于组件主动处理外部 JSON 数据
- 用户可见的`/keymap`定义、授权与提示词检查页
- 工具详情附加的完整RAW记录、未知工具的最终预览
- 外部格式与载荷计数一致性测试

这些展示和文件边界不作为组件请求/响应的载体。验证运行`cargo test -p magumu_tui`；真实终端与app组件示例由应用宿主在相同v2契约上验收
