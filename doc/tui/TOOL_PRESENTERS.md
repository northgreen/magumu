# 工具结果的屏幕展示

执行结果原样写入历史并交给模型；屏幕展示是独立只读投影，不改变成功/失败状态、权限或真实结果。组件间直接传结构化值，完整RAW JSON只在最终预览阶段格式化

## 注册与投影

`ui.tool_presenters/v2.register(Registration, 工具绑定对象, 展示器对象)`登记展示能力，Registration具有tool和generation字段。装配者从实际ToolSpec取得代次与绑定接口，不猜重启或重载后的generation

展示器契约为`ui.tool_presenter/v2.project(Request) -> Document`。Request包含：

- version必须为2
- mode为具名Compact或Detail变体
- content_version是非空且不超过128字节的内容标识，不是权限令牌；缓存同时区分提供者代次和mode
- execution是结构化ToolExecution，包括原run/call、tool_session、tool_generation、参数、进度、状态、原始结果与显式错误

Document直接返回，不包装为String(JSON)，格式与预算见[DOCUMENT.md](DOCUMENT.md)，名义类型和枚举规则见[PROTOCOLS.md](PROTOCOLS.md)。Rust实现使用Request::validate校验版本和内容标识；未知mode在ComponentValue解码时拒绝

Document只含文本、卡片、表格和语义组，不能返回Widget/Frame或选择实际颜色。组件向ui.highlights/v2声明组名/用途，由独立主题配色。外层标题、参数、进度和真实错误由宿主生成，不能被展示文字覆盖

注册者必须获授目录和精确的`ui.tool_binding_工具名十六进制_代次/v2`。绑定的describe直接返回ToolSpec，无execute；界面组件不能因此获得agent控制能力。宿主检查完整指纹、当前提供者和原签发来源，构造同契约假对象不能注册。目录不授予整个会话、系统提示词或其他工具数据

## 生命周期与失败

- 展示器绑定注册者激活代次，调用按原工具generation匹配
- tool_session隔离不同宿主运行的generation复用。缺少或不匹配来源的历史只用内置展示；该标签不代替能力授权
- 异步准备阶段调用展示器，绘制只消费已校验共享块
- 每次展示有100ms观察预算，错类型、无效Document、超时或退役均回退默认预览，不改变工具终态
- 按内容和提供者代次缓存成功/失败，迟到结果不得覆盖新结果，撤销时清除相关缓存并保留真实历史
- 老消息缺少Run且不能唯一匹配时明确保留历史回退，不凭同名工具猜测

点击卡片后F5固定原run/call，未选卡片时查看当前agent最近调用。`ui.tool.details`使用严格数据树参数run/call，校验调用归属；内部ToolRef直接保存，不再在query中编码JSON。Detail始终附加完整原始参数、结果、错误、状态，不重读文件或执行工具

默认fs.read提供路径、行号和Tree-sitter高亮；fs.patch显示已接受expected/replacement的连续差异；process.exec分开显示程序、参数、退出码、stdout和stderr。长stdout不挤掉stderr，未知工具使用最终JSON预览。Compact折叠长内容，Detail提供完整RAW记录

## 扩展与验证

执行组件本身不依赖TUI，headless无需装配展示目录。原生宿主通过presenter_contract、contract和bindings::interface取得实际契约，用生成的ToolPresenterRegistryClient注册；业务DTO由ComponentValue映射，不手写JSON方法封包

Lua协议夹具见`tui/tests/fixtures/readable_presenter.lua`；同目录protocol.lua在测试期按公开Shape构造Record/Variant，不进入生产热路径。原生模板为`tui/tests/fixtures/tool_presenter.rs`，使用公开magumu_tui DTO和NativeValue直接跨二进制ABI传值；宿主运行后才独立编译该模块，不重编译宿主或重放工具

运行`cargo test -p magumu_tui --test tool_presenters`验证Lua展示、伪造绑定拒绝、坏文档、超时负缓存、原生替换和代码租约归零。`tool_generation`验证同名换代/跨进程来源隔离，`tool_cards`验证复用call ID与F5，`reading_anchor`验证上方卡片变高和窗口变窄时保留阅读块，`semantic_content`验证主题只增加paint计数

应用组件清单、可运行Lua示例及PTY必须与v2接口同步装配，应用宿主负责整条终端链的最终验收
