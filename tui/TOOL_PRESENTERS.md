# 工具结果的屏幕展示

工具的执行结果仍是原始JSON，写入历史并交给模型。屏幕展示是独立的只读投影，不改变工具成功/失败状态、权限或结果内容

## 注册

`ui.tool_presenters/v1` 提供：

```text
register(描述JSON, 只读工具绑定对象, 展示器对象) -> null
```

描述字段为 `tool` 和 `generation`，例如 `{"tool":"sample.read","generation":1}`。装配者需从实际 `ToolSpec` 取得代次和工具接口身份，不能假设代次在重启或重载后不变

展示器对象契约为 `ui.tool_presenter/v1`：

```text
project(请求JSON) -> Document JSON
```

请求包含：

- `version: 1`
- `mode: "compact" | "detail"`：对话摘要或独立详情窗口
- `content_version`：调用快照的非空内容标识，不是权限令牌；缓存也需区分提供者代次和mode
- `execution`：当前调用身份、原工具代次、参数、进度、状态、原始结果或显式错误

Document格式见 [DOCUMENT.md](DOCUMENT.md)。返回文本、卡片块、表格及语义组引用，不能返回终端Widget或Frame，也不由展示器选择实际颜色；组件通过ui.highlights/v1声明组名与用途，独立主题决定映射。列表与分页在工具卡片内作为只读内容展示。外层标题、参数、进度和真实错误由宿主生成，不受展示器“成功”等文字影响

注册者必须被明确授予展示目录与对应的 `ui.tool_binding_工具名十六进制_代次/v1`。绑定只有 `describe()`，不暴露工具执行能力；界面组件仍不能在清单中依赖 `agent.*` 服务。宿主核对绑定契约指纹与签发提供者身份，仅构造同样契约的假对象不能注册。目录不授予整个会话、系统提示词或其他工具数据

## 生命周期与失败

- 同名工具按原generation匹配，展示器绑定注册者激活代次
- generation是进程内计数，ToolExecution还保存宿主tool_session。不同宿主运行或缺少来源标签的历史仅使用内置展示，不能因为重启后generation数值相同而交给新展示器。来源标签不代替只读能力授权
- 展示在异步准备阶段计算，绘制只消费准备好的块
- 每次展示有100ms观察预算；坏JSON、无效Document、超时或退役均回退到默认预览
- 失败按调用内容及展示器代次缓存，不每帧重复尝试；迟到结果不能覆盖新结果
- 目录撤销时清除相应缓存，保留真实历史和原始输出
- 旧历史无法唯一关联到原调用时使用默认展示，不借同名工具猜测
- 点击一张可关联的工具卡片后按F5，打开它对应的原Run与call；没有选中卡片时查看当前agent最近调用
- `ui.tool.details`动作也接受 `{"run":123,"call":"call-id"}`，校验调用属于当前agent；不会按名称或焦点变化重定向
- 详情请求 `detail` 展示，并始终附加完整原始参数、结果、错误和状态；展示文字不能把执行失败改成成功
- Message记录原Run，允许供应商跨Run复用call ID；旧消息缺少Run且不能唯一匹配时明确保留历史回退

默认展示：`fs.read`显示路径、行号和按扩展名选择的Tree-sitter高亮；`fs.patch`从已接受的expected/replacement生成连续修改区差异；`process.exec`分开显示程序/参数数组、退出码、stdout与stderr。长stdout不会挤掉stderr；未知工具使用JSON预览。compact折叠长内容，detail提供更长展示和完整原始记录，不重新读文件或执行工具

## 语言与示例

工具包可提供独立的UI展示组件，执行组件本身不依赖TUI；headless不装配展示目录也能执行工具

- Lua可运行示例：`app/components/tool-presenter.lua`及同名JSON清单。先加载Lua运行时，再执行 `/component-load app/components/tool-presenter.json`。示例明确绑定最初的 `fs.read` generation=1；工具已换代时，按实际ToolSpec修改requires与注册generation，不能猜当前代次
- 原生Rust模块模板：`tui/tests/fixtures/tool_presenter.rs`。由装配者注入精确注册描述与只读绑定，`Module`导出activate/project，按请求mode生成Document JSON；只依赖compat/native及serde_json，不链接TUI
- 原生宿主可使用 `presenter_contract()`、`contract()`与 `bindings::interface(&spec)`，通过Object导出project并向目录register；`Request::parse()`严格解析版本、mode和内容版本

## 验证

`cargo test -p next_tui --test tool_presenters` 使用真实agent执行结果，验证Lua展示、伪造绑定拒绝、坏文档、慢回调负缓存，以及运行中再编译加载的未知原生展示器V1/V2。`app/tests/pty_components.py`还验证固定app二进制后才编译、加载与同路径替换原生展示器。替换只改变显示，不重跑工具；旧对象失效，释放后原生代码会话归零

`tool_generation`验证同名换代、旧进程generation碰撞与恢复后的结果隔离；`tool_cards`验证跨Run复用ID、单卡片与点击F5；`reading_anchor`验证上方卡片变高和窗口变窄不改变当前阅读块。`app/tests/pty_conversation.py`执行真实读文件、补丁与进程，检查卡片背景、token颜色、完整原始记录、Lua示例和窄表格，全部使用本地回环模型
