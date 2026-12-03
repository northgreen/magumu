# 新增 TUI 界面

读者：准备增加斜杠命令、全局 Action、Buffer 内容或工具展示器的人。
前置：[TUI 指南](../../tui/README.md)、[按键指南](../tui/KEYMAP.md)、
[补全](../tui/COMPLETION.md)、[窗口场景](../tui/SCENE.md)。

## 1. 选择界面形态

| 目标 | 契约 | 入口 |
|---|---|---|
| 斜杠命令 | `ui.commands/v3` + `ui.command_handler/v2` | `tui/src/components/command_registry.rs` |
| 命令参数补全 | `ui.argument_completer/v1` | 同上，`register_completed` |
| 全局或局部 Action | `ui.actions/v3` + `ui.action_handler/v2` | `tui/src/actions.rs` |
| Buffer/Window 内容 | Buffer/Window/Tab 框架 | `tui/src/framework/`、`tui/src/workspace/` |
| 工具结果展示 | `tool-presenter` 契约 | `tool-presenter/`、[展示器](../tui/TOOL_PRESENTERS.md) |
| 主题与语法 | 主题/语法组件 | [主题](../tui/THEMES.md)、`syntax-engine/` |

## 2. 斜杠命令

命令由语法、handler 和可选补全器三部分组成：

```rust
use magumu_tui::components::command_registry as registry;

let handler = /* ui.command_handler/v2 对象 */;
let completer = /* ui.argument_completer/v1 对象，可省略 */;
directory
    .register_completed(caller, spec, handler, completer)
    .await?;
```

规则：

- `SlashCommand` 描述名称、用法、说明和 `CommandSyntax` 参数路由。
- handler 返回有界提示文本；业务操作经正常 `Command` 提交，不伪造执行结果。
- 补全器只返回 `value`、`label`、`description` 和 `revision`；
  宿主重新定位参数、校验控制符和预算，再生成单参数编辑。
- 提供者等待预算 100ms，单次最多 100 项、64KiB；超时或失败不改草稿。
- 注册回执绑定 owner 和 generation；退役后旧 generation 失效。
- `PathBase::Configuration` 需要同时注册自有补全器；宿主不猜配置路径。

参数补全只做候选，执行仍由 handler 在提交时复核权限和状态。

## 3. Action 与按键

Action 适合快捷键和全局操作：

1. 实现 `ui.action_handler/v2` 对象，`invoke` 返回有界提示文本。
2. 构造 `ui.action.descriptor/v3`：`id`、`name`、`scope`、`description`、
   `version`、`parameters`。
3. 通过获授的 `ui.actions/v3` 注册；描述符与 handler 共享 owner 和代次。
4. 绑定按键：

```rust
use magumu_tui::keymap::{Binding, BufferRule, Config};

let config = Config {
    buffers: vec![BufferRule {
        buffer: "example.panel".into(),
        mode: None,
        minor_modes: vec![],
        bindings: vec![Binding::action(&["F2"], "example.inspect")],
    }],
    ..Config::default()
};
buffer.keymap(config).await?;
```

规则：

- Buffer 键必须是该句柄的稳定键；局部规则以 `buffer.<稳定键>.` 命名。
- Hydra 作用域只能是 `buffer_view`；局部绑定可调用自己注册的动作和允许的本地编辑动作。
- 外部 Action 触发后异步运行；同一视图同一动作运行中再次触发返回 busy。
- 退役撤销自己的规则和动作；用户定义、窗口和最后内容保留。

## 4. Buffer 与窗口内容

界面基于 Buffer / Window / Tab：

- Buffer 保存内容与视图状态；Window 持有内容引用、视口、光标和选择。
- Tab 保存窗口布局；同一 Buffer 可由多个 Window 展示。
- 内容准备在绘制之外完成；`render` 只读已准备数据。
- 长内容分页、滚动、选择和文档页使用 `ui.document/*`、`doc/tui/DOCUMENT.md` 的约定。
- 工具卡片、Markdown、Mermaid 和图片走已有展示器与场景类型。

新增窗口或面板时，先读 `tui/src/framework/AGENTS.md` 与
`tui/src/workspace/AGENTS.md`，确认身份、布局、焦点和关闭顺序。

## 5. 工具展示器与主题

- 工具结果页实现 `tool-presenter` 契约，返回有界页面和投影；
  不重新读取文件或执行命令。
- 主题组件声明颜色、样式和旧主题迁移；语法高亮由 `syntax-engine` 提供。
- 官方模块通过 `app/distribution.json` 分发；运行中加载使用组件清单。

## 6. 测试

```sh
cargo test -p magumu_tui
cargo test -p magumu_tui --test argument_completion
cargo test -p magumu_tui --test component_commands
python3 app/tests/pty_keymap.py
python3 app/tests/pty_presentation.py
python3 app/tests/pty_components.py
```

参考实现：

- Rust 命令与补全：`tui/tests/argument_completion/extensions.rs`
- Lua 补全：`tui/tests/argument_completion/fixtures/complete.lua`
- 原生晚编译：`app/tests/fixtures/component_module.rs`

覆盖注册、重复名、代次、补全预算、按键冲突、关闭排空和迟到结果。

## 7. 同步文档

- 命令与按键：[doc/tui/KEYMAP.md](../tui/KEYMAP.md)
- 补全：[doc/tui/COMPLETION.md](../tui/COMPLETION.md)
- 协议版本：[doc/tui/PROTOCOLS.md](../tui/PROTOCOLS.md)
- 场景与文档页：[doc/tui/SCENE.md](../tui/SCENE.md)、[DOCUMENT](../tui/DOCUMENT.md)
- 展示器：[doc/tui/TOOL_PRESENTERS.md](../tui/TOOL_PRESENTERS.md)
- 新增配置字段：[ADD_CONFIG_FIELD](ADD_CONFIG_FIELD.md)

## 8. 清单

- [ ] 选择了正确的契约与注册入口
- [ ] handler/补全器有界，错误不改变草稿
- [ ] owner、generation、退役与关闭顺序正确
- [ ] 按键绑定使用稳定 Buffer 键
- [ ] 单元测试与 PTY 通过
- [ ] 对应 TUI 文档已同步
