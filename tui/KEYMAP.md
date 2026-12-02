# 动作、模式与按键

键盘、斜杠命令和命令面板使用同一条动作派发链。
ActionRegistry（`ui.actions/v3`）管理动作描述与外部处理器；
KeymapService（`ui.keymaps/v2`）保存规则目录并发布Config。
两者是独立core组件，使用同一个Application；用户配置文件使用严格字段
校验的无版本JSONC，旧根version与扁平键映射明确拒绝

Desktop保存焦点、每个Window的活动Mode、未完成序列和Hydra状态。Buffer共享绑定定义，显示同一个Buffer的两个Window可以分别处于edit和browse；文本共享，模式和视口独立

输入模式默认 `Alt+v` → `edit.paste_image` 显式读取剪贴板图片，
`Alt+Backspace` → `edit.remove_image` 删除末张。它们可按普通Action重绑；
普通文本粘贴不触发图片读取。草稿和平台后端见[图片说明](../app/IMAGES.md)

## 命令声明与执行分工

`src/commands.rs` 的内置名称和说明以及 `src/commands/syntax.rs` 的语法由内置提供者注册到 `ui.commands/v3`；usage由语法生成，执行复用同一UTF-8词法范围。动态命令也进入同一目录。目录生成的 generation 标识一次注册，和公开接口版本、Action version 分开

斜杠候选与命令shortcut共享命令描述；候选只填入命令词，提交后转为
`command:/名称`，shortcut直接触发该动作。独立Action面板使用动作目录，
Enter直接执行所选Action。Keymap负责输入映射，Action派发固定Window/Buffer
并异步调度，命令目录按原generation调用处理器，Coordinator确认业务提交。

描述、快捷键和普通回调返回的文本都不授予业务权限。公共命令只能返回Notice，受限 `ui.command_control/v3` 注册的内置处理器才可返回Builtin业务操作。回调返回后再次检查注册代次；业务结果入队前复核原Window/Buffer/agent。内置窗口命令允许主动切焦点，没有业务结果时不会误判为迟到提交

外部Action在排队、取得调用租约后、返回提示前分别核对原目标和handler身份；节点的场景owner、树身份和revision在真正调用前复核。处理器可合法更新自己的场景，返回提示不会要求旧节点仍存在，但不能把提示转移到另一个焦点视图。取消等待保留core调用的busy互斥，旧失败只取消原输入generation

Mode的input可选text、ignore或palette，未指定时沿extends继承，因此自定义Mode继承edit后仍能正常打字；文本行为不会让只读Buffer变成可编辑

Buffer规则还可指定minor_modes数组，按列出的顺序在Buffer局部绑定之后、主模式之前查找；瞬态候选模式仍优先。扩展的局部Mode及其继承只能引用同一获授Buffer的命名空间，不能借模式继承绕过动作授予

## 默认操作

- `edit`：直接打字；Enter发送，Alt+Enter换行；↑↓在多行内移动或浏览历史，Ctrl+p/n浏览历史，Tab补全
- `browse`：↑↓或j/k移动/滚动，PageUp/Down翻页，i返回输入
- `tasks`：继承browse，a验收、p暂停、r恢复、x取消
- `inbox`：继承browse，y批准、n拒绝
- `palette`：筛选全局Action，Tab补全ID及参数分隔符，Enter执行
- `candidates`：上下选择、Tab/Enter仅补全、Esc关闭提示；只在存在合法斜杠候选时临时激活

Alt+1～4 将会话、任务、收件箱、运行时 Buffer 绑定到初始会话 Window，保留当前
Tab、布局和焦点。目标通过固定 WindowId 保存，关闭后提示缺失并保持其他窗口
原样；detach 保留目标身份，切换内容保持现有布局引用。Alt+↑↓切 agent；
F5～8打开工具、差异、摘要、提示词，
F9打开命令面板，F1～4默认空闲。Ctrl+c先清空草稿，否则取消当前视图的外部动作
或agent执行；Ctrl+d退出应用。

Alt+x、F9或Browse下的`:`打开独立全局Action面板。面板显示中文可读名、
稳定ID、用途和scope，按名称/ID/用途模糊匹配；仅列出global动作。
有参数时输入`Action ID :: JSON`，ID取面板中实际可见的动作，JSON须符合该动作
参数Schema。分隔符两侧各保留一个空格。
Tab补全，Enter执行，Esc恢复原焦点；筛选文本归独立Buffer，agent草稿保持原文。
面板为无边框阴影浮层；参数或执行失败进入统一右上消息气泡。

默认一个 Workspace Tab，初始会话 Window 持有 Conversation、Tasks、Inbox、
Runtime 四个 Buffer。Alt+Left/Right 切换焦点 Window 的真实内容引用列表；
新绑定追加内容引用，后台项也保活 Buffer。Ctrl+w n/p 切换桌面 Tab。
视口、光标和选择位置归 Window，并按内容保存/恢复；跨 Tab 复用同一 Window
时共享这份状态，分割创建的 Window 各自保存视口。
单击及零位移拖动保持Browse，首次有效拖动才进入Visual。

### 交互终端与通知

`terminal.enabled=true`后Alt+t打开受管终端。捕获输入时Ctrl+c交给内部程序；
Ctrl+]或旧终端的Ctrl+5释放捕获，随后Alt+Delete结束终端进程，
Alt+x打开全局Action面板；Alt+Enter重新捕获。
默认Ctrl+d仍退出宿主；修改宿主退出键后可把Ctrl+d用于客体EOF。
普通编辑模式下Alt+Enter继续换行。
关闭最后一个终端引用或退役组件时等待进程树和core作用域回收。
终端配置见[配置指南](../app/CONFIGURATION.md#可选终端lsp与只读支线)。

前台及后台消息、授权与动作失败统一显示右上气泡；流式内容按Run和阶段合并。
Linux桌面通知使用受管notify-send及gdbus关闭路径，缺少工具或通知服务时
在界面保留可观察状态，TUI内提示继续作为操作反馈。

### 窗口序列与Hydra

原有`Ctrl+w`后接v/s/w/c/f/t/n/p/i/m继续有效，分别是左右分割、上下分割、下个窗口、关闭窗口、浮动/平铺、新Tab、下/上Tab、返回输入、模态收件箱

`Ctrl+w t`（`ui.tab.new`）继承当前布局并复用 Window 身份，随后各 Tab 可分别
调整布局。`Ctrl+w c`（`ui.window.close`）全局销毁焦点 Window，从全部 Tab 移除
并释放内容引用。以下独立动作可从 Alt+x/F9 全局面板执行，默认键位留空：

| Action | 操作 |
|---|---|
| `ui.window.detach` | 移除当前 Tab 的焦点成员，保留 Window 及内容引用 |
| `ui.tab.close` | 关闭当前布局页，保留其成员窗口 |
| `ui.buffer.close` | 释放焦点 Window 的当前内容引用 |

零布局引用的 Window 可重新挂载；Window 内容引用清空时全局关闭，Buffer 的
最后有效内容引用及显式持有租约释放后自动关闭。

`/buffers` 管理页默认 Enter → `buffers.open`，Delete → `buffers.close`。
Enter 在已挂载窗口行切到记录的 Tab 并聚焦，在未挂载窗口行以平铺方式挂入当前
Tab，在内容行绑定到返回的父窗口。Delete 全局关闭窗口行；内容行要求先选择
对应窗口。管理页普通字符用于搜索，Backspace 删除筛选字符，方向键选择项目。

`Ctrl+w Space`进入持续窗口Hydra：按w/v/s/f/n/p可连续操作，i返回输入并退出，Esc只退出Hydra。提示不抢焦点。用户可以另定义head和作用域

## 配置

Keymap 使用严格字段校验的无版本 JSONC，可写行注释、块注释及尾随逗号。
平台配置目录自动发现 `keys.jsonc` 或 `keys.json`；双文件报歧义，缺失采用
内置键位。显式 `--keys PATH` 优先，缺失或损坏均明确报错。项目目录的
Keymap 须经 `--keys` 明确选择。平台目录及 Schema 关联见
[配置指南](../app/CONFIGURATION.md)。以下严格 JSON 片段也可直接使用：

```json
{
  "prefix_timeout_ms": 3000,
  "scroll": {"enabled": true, "reduced_motion": false},
  "global": [
    {"keys": ["F2"], "mode": "browse"},
    {"keys": ["F3"], "mode": "edit"}
  ],
  "modes": {
    "browse": {
      "bindings": [{"keys": ["j"], "action": "ui.scroll", "args": {"lines": 1}}]
    },
    "tasks": {
      "extends": ["browse"],
      "bindings": [{"keys": ["a"], "action": "agent.task.accept"}]
    }
  },
  "buffers": [
    {"buffer": "builtin.tasks.0", "bindings": [{"keys": ["F4"], "action": "agent.task.pause"}]}
  ],
  "hydras": {
    "review": {
      "title": "任务检查",
      "scope": "buffer_view",
      "unknown": "exit_consume",
      "heads": [
        {"keys": ["j"], "action": "ui.select.down", "hint": "下一个", "after": "stay"},
        {"keys": ["k"], "action": "ui.select.up", "hint": "上一个", "after": "stay"},
        {"keys": ["a"], "action": "agent.task.accept", "hint": "验收", "after": "exit"}
      ]
    }
  }
}
```

定义Hydra后，用任一绑定的`"hydra":"review"`进入。`keys`数组表示依次按键，元素内的`+`表示同时按下；空格和加号分别写Space、Plus。支持方向键、Home/End、PageUp/Down、Backspace/Delete、Esc、Tab、Enter、F1～F24与Ctrl/Alt/Shift

绑定必须恰好指定action、mode、hydra、consume或unbind中的一种。action默认公开版本1，可用`"version":2`明确指定其他版本。args严格按动作参数契约校验。普通无参数动作省略args；ui.scroll使用整数lines，ui.window.split可使用axis=horizontal/vertical

when支持editable、modal、agent布尔条件和精确mode名称，例如`"when":{"editable":false}`。条件不成立时继续下层，不执行任意脚本表达式；退出/取消的全局安全入口不能添加条件

旧扁平键位、根version、未知字段及重复字段均会被拒绝

### Vim常用编辑子集

默认维持直接输入。用以下严格无版本Keymap显式启用；所有可编辑窗口首次进入Normal：

```json
{"modes":{"edit":{"extends":["vim"]}}}
```

也可只给一个准确Buffer语义键设置`mode: "vim"`，例如
`{"buffers":[{"buffer":"builtin.editor.2","mode":"vim"}]}`。
Buffer规则是精确名称匹配；`*`没有通配含义。`/keymap`可查看当前目录。
配置Schema公开这两个示例，拒绝未知字段、错误类型和继承环；无需用户version。

支持Normal、Insert、Visual、VisualLine；状态栏显示有效模式和待完成的操作/计数。
`h/j/k/l/w/b/e/0/^/$/gg/G`移动，`i/a/I/A/o/O`插入，`x`删除，
`d/c/y`配合运动或`dd/cc/yy`操作整行；前置和运动计数相乘，最大10000。
`v/V`切换字符/行选区，`p/P`放置共享Buffer匿名寄存器，`u/Ctrl+r`撤销/重做，
`.`重复最近一次修改，前置计数覆盖原修改的前置计数。
`d2G`及`d2gg`中的计数是绝对行号，`2d3j`按六行运动选中七整行。
补全进入插入重放记录，dot重放实际接受的规范文字及相对字素替换，
无需重查候选目录；补全撤销仍是独立事务。Visual按字素绘制，沿用
主题`ui.mode`，输出窗口的只读Visual与编辑策略相互独立。

Insert内Enter换行，Normal内Enter提交。`Ctrl+s`是两种模式均可用的明确提交动作；
通过Keymap重绑`edit.submit`可替换它，终端无需提供Ctrl+Enter。
Esc先关闭补全，再返回Normal。`Ctrl+d`退出、`Ctrl+c`清草稿/取消依旧优先。
Bracketed paste始终插入原文；插入会话、operator、补全应用、粘贴各自是撤销事务。
正文与最多128项/8MiB的撤销日志归Buffer；Window分别保存模式、光标和半截操作。
其他窗口修改后，过期Visual范围及半截operator失效；共享寄存器可跨窗口yank/put。

`Alt+y`调用`edit.copy`，复制Visual原文或整个草稿；`Alt+p`调用`edit.paste`，
通过可替换`ui.clipboard/v1`读写平台UTF-8文本。平台失败显示明确类型，复制失败保留
Visual选区。异步返回核对原Window/Buffer/revision/字节光标。普通`y/p`使用Buffer
匿名寄存器，平台剪贴板仅由显式动作访问；平台读取以一次原文粘贴事务提交。

这是明确的常用子集：Ex、宏、具名寄存器、text objects、块选择与多光标未提供。
实现保留原字素Editor；2026年核验modalkit0.0.32的官方按键层与EditRope执行层后，
此处采用宿主可审计的小状态机，保持Buffer正文与撤销的唯一权威。

### 平滑滚动

PageUp/Down默认平滑；滚轮、单行键、`ui.scroll`及定位保持即时。
滚轮以当前画面为基准，反向立即响应、松手即停，并取消该窗口未完成的翻页目标。
`scroll.enabled=false`或`scroll.reduced_motion=true`立即滚动；省略scroll采用
上述示例默认值，设置由同一键位Schema声明，布尔字段拒绝null和数值

连续输入累计到目标，反向直接修正目标。每个Window与嵌套Scroll独立保存
运动状态；切窗提交原窗口合法目标，换Buffer回收旧运动。向上回看立即退出
跟随，目标回到底部后接续最新流内容。resize以源行锚点映射展示和目标，
宽字仍按正文真实换行边界裁剪

运动复用最高30fps帧循环；到位即移除运动票据，稳定内容只重绘缓存。
内部曲线参考本机vim-smoothie提交`df1e324`（2026年核对）：
`10 + 10 * |剩余距离|^0.9`行/秒，保留小数行余量，迟帧dt最多50ms，
每步夹紧到目标。速度系数属于实现细节，配置只公开动画和低运动开关

### 规则与冲突

先限定模态范围，再依次匹配安全入口、Hydra、瞬态Mode、Buffer局部绑定、Mode及继承、全局绑定、默认文本行为。同一层用户覆盖组件和内置定义

- unbind移除该层绑定并继续查找下层；consume消费按键并停止
- 一旦某层接收前缀，就独占这段序列；未知后续键取消并消费，不回放
- 完整动作与更长序列前缀不能歧义重叠；前缀可Esc取消，可选超时只取消不补执行
- Action缺失或版本错误不会回退触发另一个同键动作
- 配置出错保留旧快照。未知字段、Mode循环、重复键、非法参数和缺失退出入口均报错
- 可以重分配退出/取消，但必须保留单键序列的无条件入口；插件不能占用这些入口

终端不能区分的事件不会凭空变成不同绑定，例如部分终端会把Ctrl+i与Tab合并

## Hydra作用域

head的after默认stay，exit在派发前退出；head也可以指定hydra目标来显式切换，不使用隐式嵌套栈。动作失败退出对应输入会话，旧动作迟到失败不会关闭后来进入的另一Hydra

scope为buffer_view时离开该视图退出；tab允许同Tab移动焦点，切Tab退出；desktop允许管理窗口与Tab，只向可信用户配置开放

unknown可选exit_consume（默认退出并消费当前键）或exit_and_reprocess（退出后仅把当前键重新匹配一次）。timeout_ms为进入后最大持续时间。焦点、模态、目录代次变化会清除不再合法的Hydra和前缀；Bracketed paste作为一次文本输入，不逐字符执行head

## 帮助与原子更新

`/keymap`打开合并后的定义；`/describe-key Ctrl+w v`解释序列的解析结果和有效/遮蔽来源，不执行动作。状态栏显示Mode、Hydra提示和未完成序列

可信Rust宿主可通过`DesktopSession::dispatch(InputAction::ConfigureKeymap(config))`原子更新，通过`InputAction::Invoke { action, args }`显式调用动作。这些是宿主控制入口，不授予普通扩展。静态配置引用的Action必须已存在；未知外部动作应先加载模块再通过受控宿主更新，或由模块注册局部规则

## 跨语言扩展

扩展获授ui.actions/v3后注册自己的命名空间Action，直接提交Descriptor。
目录与Descriptor为v3，handler接口沿实际宏保持v2。Lua调用示例：

```lua
local registry = ctx:require('ui.actions/v3')
local handler = ctx:object(ctx:describe('ui.action_handler/v2'), {
    invoke = function(args)
        local request = args[1]
        -- request包含action、version、arguments及触发时的window/buffer/agent
        return '操作完成'
    end,
})
local descriptor = ctx:record('ui.action.descriptor/v3', {
    id = 'example.inspect',
    name = '查看内容',
    scope = 'global',
    description = '查看当前内容',
    version = ctx:integer('1', false),
    parameters = ctx:variant('ui.schema.shape/v2', 'Dynamic', {}),
    types = {},
})
registry:register(descriptor, handler)
```

处理器返回有界提示文本，不能靠伪造结果直接发起业务管理命令。外部Action按原提供者代次持有租约，参数错误不执行；按键触发后异步运行，同一视图同一动作运行中再次触发返回busy。退出回收任务和作用域，不自动重试非幂等动作

键盘触发的斜杠命令和动态shortcut也异步执行。嵌入DesktopSession的可信宿主应在subscribe通知后用take_action_reply排空已完成的业务提交结果；内置终端已自动处理。返回pending不代表任务已经提交或执行成功，显式InputAction::Invoke仍可等待完整动作结果

Ctrl+c取消当前视图对外部动作的等待，不强行中断已经进入core的外部处理器；已开始的操作继续受调用租约监管并收尾，副作用不会自动撤销。界面明确显示已取消等待，根关闭仍等待受管操作清理，不把停止等待报告成外部操作已回滚

通过获授的Buffer句柄注册局部Config，不能传配置JSON字符串。Rust客户端示例：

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

Buffer键必须是该句柄的稳定键。扩展Mode/Hydra需以`buffer.<稳定键>.`命名，Hydra只能是buffer_view；局部绑定可调用自己注册的Action，以及明确允许的本地滚动/选择/基础编辑动作，不能给自己增加全局或宿主管理能力

提供者退役撤销自己的局部规则和动作，保留用户定义、窗口和最后内容。用户引用标记不可用；同名新代次重新验证公开版本和参数后才能启用，已排队旧调用不能重定向。原生模块使用完全相同的自描述契约，无需业务类型专用语言绑定

## 性能与验证

普通键位匹配、文字插入使用本地编译快照，不查询目录、不新建Scope、不往返完整Editor。替换ui.editor/v2策略时接收类型化EditorRequest，其中按键是由语义动作转换的规范事件；没有v1 JSON兼容轨。协议类型与错误分层见[PROTOCOLS.md](PROTOCOLS.md)

运行`cargo test -p magumu_tui`以及`python3 app/tests/pty_keymap.py`。`pty_components.py`还在固定app已运行后才构建原生模块，验证原生Action与Buffer局部F2实际改变面板，宿主哈希不变。性能基准为`cargo test -p magumu_tui --test input_latency -- --ignored --nocapture`
