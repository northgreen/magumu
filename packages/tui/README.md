# magumu_tui

面向多个本地 agent 的 Ratatui/Crossterm 全屏调度台

```sh
cargo run -p magumu -- --memory
```

界面基于 Buffer / Window / Tab 框架：Buffer 保存内容，Window 持有内容引用和
视口，Tab 保存窗口布局。默认一个 Workspace Tab，包含概览、状态、agent 列表、
会话和输入窗口；初始会话窗口持有 Conversation、Tasks、Inbox、Runtime 四个
Buffer。所有 Window 平等，Alt+1～4 固定切换初始会话窗口的业务内容，保持当前
焦点。默认目标关闭后提示缺失，其他窗口保持原样；移出布局保留该目标身份。

## 窗口与 Tab

- 同一个 Buffer 可由多个 Window 展示，各 Window 分别保存视口、光标和选择
- 同一个 Window 可挂载到多个 Tab，共享内容绑定和逐 Buffer 视图状态；各 Tab
  分别保存成员、布局形态和焦点
- 平铺窗口通过横纵分割树排列；浮动窗口支持锚点、尺寸、偏移、层级和模态
- 平铺与浮动互转保留窗口身份、内容和视口；新 Tab 继承当前布局及 Window 身份，
  随后可分别调整布局
- 关闭 Window 从所有 Tab 移除该身份并释放全部内容引用；detach 只移除指定 Tab
  的成员位置，零布局引用的 Window 仍保留内容并可重新挂载
- Buffer 最后一个有效内容引用释放后自动关闭；Window 最后一个内容引用释放后
  全局关闭。后台内容页签也计入内容引用，布局成员数量单独统计
- Tab 不绑定某个 agent，可以把不同 agent 的会话、任务、收件箱排在一起
- 状态和标题显示 Tab、Window、Buffer 身份，便于定向操作

先按 **Ctrl+W**，再按下列一个键：

| 后续按键 | 操作 |
|---|---|
| v / s | 左右分割 / 上下分割，展示同一个 Buffer |
| w | 循环切换窗口焦点 |
| c | 全局关闭当前 Window，释放其内容引用 |
| f | 当前窗口在平铺与浮动间转换 |
| t | 新建并切换到继承当前布局的 Tab |
| n / p | 下一个 / 上一个 Tab |
| i | 聚焦输入窗口；当前 Tab 没有输入窗口时打开输入浮窗 |
| m | 打开模态收件箱，处理授权和提问 |

窗口布局通过 Action 与 Keymap 操作，Ctrl+D 或 `/quit` 退出应用
`/buffers` 打开内容与窗口管理页：Enter（`buffers.open`）聚焦已挂载窗口，
或把未挂载窗口以平铺形式挂到当前 Tab；内容行在返回的父窗口打开该 Buffer。
Delete（`buffers.close`）全局关闭选中的窗口，内容行须先选择对应窗口。

Alt+x/F9 的全局 Action 面板可执行 `ui.window.detach`，将焦点窗口移出当前
Tab；`ui.tab.close` 关闭当前布局页并保留成员窗口；`ui.buffer.close` 释放焦点
Window 的当前内容引用。三项动作均无默认快捷键。

若要并排看两个 agent，可先聚焦会话窗口并分割，再在其中一个窗口用
Alt+Up/Down 切 agent，另一个视图保留原内容

鼠标点击按从上到下的窗口层级定位焦点，滚轮操作指针下的视口。浮动窗口关闭后恢复有效的先前焦点。模态浮窗限制背景焦点和 Tab 切换，Esc 关闭后可继续其他工作；关闭授权视图不等于已经回答授权

框架公开在 `magumu_tui::framework`，可用 `Desktop<B>` 注册自定义内容。框架管理身份、引用、布局、失效通知与输入目标；业务适配层负责生成正文和执行操作。这里的 Buffer 指应用内容对象

当前窗口排列保存在进程内，重启重新装配默认 Tab；业务历史仍由 Journal 独立恢复

## 按键

按键现由独立的ActionRegistry与KeymapService统一处理，支持Mode、Buffer局部映射、多键序列和持续Hydra。用户配置、跨语言注册与解析规则见[Keymap指南](../../doc/dev/tui/KEYMAP.org)。`Ctrl+W Space`进入持续窗口操作；`/keymap`查看定义，`/describe-key Ctrl+w v`解释按键但不执行

| 按键 | 操作 |
|---|---|
| Alt+1 / Alt+2 / Alt+3 / Alt+4 | 默认 Window 切换会话 / 任务 / 收件箱 / 运行时 Buffer |
| Alt+Left / Alt+Right | 焦点 Window 切换上一个 / 下一个内容引用 |
| Alt+Up / Alt+Down | 切换 agent |
| Enter / Alt+Enter | 编辑窗口中提交 / 换行 |
| Tab | 补全命令或 `@relative/path` |
| Up / Down | 编辑窗口中移动光标或浏览历史；列表窗口中选择项目 |
| PageUp / PageDown | 滚动当前焦点窗口，不改变其他视口 |
| F5 / F6 / F7 / F8 | 工具记录 / 最近文件差异 / 摘要 / 提示词快照 |
| Alt+x / F9 | 独立全局Action面板 |
| Esc | 关闭候选或当前浮动窗口 |
| Ctrl+C | 草稿非空时清空，否则取消当前 agent 的 Run |
| Ctrl+D | 关闭并退出 |

### 斜杠命令候选

在输入框键入 `/` 会在上方弹出候选列表，显示命令和中文说明，底部显示当前项的参数用法。继续输入前缀可实时过滤，例如 `/mo` 只匹配 `/model`

- ↑/↓ 选择候选，支持首尾循环
- Tab 或 Enter 只把选中命令填入输入框，并追加空格，不执行
- 输入参数后再按 Enter 提交；无参数命令补全后再按一次 Enter
- Esc 关闭候选，保留草稿；继续修改命令前缀时重新显示
- 开始输入参数、多行内容或在命令中间编辑时，不显示命令词候选，也不抢占原编辑和历史操作

候选状态随窗口和Buffer保存，是锚定输入窗口的非模态浮窗。
Alt+x/F9及Browse冒号打开独立全局Action面板，模糊筛选中文名、ID和用途；
Tab补全，Enter执行，Esc恢复原焦点。参数格式为`Action ID :: JSON`。
面板查询与agent草稿各归独立Buffer。`@path`文件补全继续使用Tab。

括号粘贴原样插入多行内容，不自动发送。输入视口跟随光标。`@path` 附加工作区 UTF-8 文件，每个最多 64 KiB，总计最多 128 KiB，路径必须通过当前工作区边界检查

只有焦点编辑窗口接收文字和粘贴。只读窗口不会修改后台草稿；按 i 或 Ctrl+W、i 返回输入，按 `/` 可聚焦输入并开始命令

## 调度命令

```text
/agent 审查员 reviewer demo /path/to/workspace
/task 实现功能 | 测试通过且行为已验证
/taskdep 3 审查已完成的实现
/assign 3 2
/pause 3
/resume 3
/cancel 3
/handoff 3 5
/accept 3
/rework 3 补充回归测试
/stop 2
/start 2
/worktree /path/to/new-workspace
```

普通文本创建任务并排入当前 agent 队列；`/task` 只创建未分配任务。任务命令携带已观察修订号，发生竞争时报告冲突，不覆盖其他执行者修改。`/worktree` 创建 Git/Jujutsu 工作区，不合并结果

任务视图用 Up/Down 选择，a/p/r/x 分别验收、暂停、恢复或取消。执行结束与用户验收是不同状态

## 交互与能力

```text
/answer 12 allow
/answer 12 deny
/answer 13 补充需求
/send 5 请检查最新变更
/model provider-name
/role packages/app/roles/reviewer.json
/load packages/app/tools/greet.json
/unload lua.greet
/compress
/rebuild
/ctx-flush
/inspect context
/inspect context --page 2
/inspect context -- 临时user正文
```

收件箱用 y/n 处理授权，自由文本问题使用 `/answer`。请求显示 agent、任务及精确参数。已取消或过期请求的迟到回答会被拒绝

`/inspect context`以主题高亮的只读文档显示预算、物化状态和有序消息。
底栏读取最近真实请求的冻结用量，显示System/Tools/M0/M1/History/Current/
Runtime/Image互斥估算；检视页另列输出预留、输入上限、分项占比及候选修订。
图片按与硬预算相同的瓦片成本计入，供应商usage单独保存。

`/ctx memory|note|search|expand|reduce {JSON参数}`使用与模型工具相同的参数
Schema、角色权限、任务来源和知识权威，例如：

```text
/ctx search {"query":"布局","from":"2026-11-26","offset":0,"limit":10}
/ctx expand {"message":901,"offset":0,"limit":4096}
/ctx reduce {"drop":"901-903,908"}
```

消息选择器使用稳定消息ID；检索支持UTC日期和分页，批量修改保留CAS与原子校验。
执行需要已有任务来源，结果以字面数据展示；读取保持零生成，后台维护默认关闭。
用户与工具正文有独立背景；警告、错误、调用参数和Schema区分层级。
正文按字面量保留，Markdown标记不会被渲染掉，也不会执行终端控制序列。
每页最多64KiB或4096换行，翻页重新冻结快照；检视不发送模型请求。

角色变更影响后续提示词和实时工具权限检查。新工具只对显式允许它的角色可见。Alt+4 查看工具代次和权限，以及共享core的组件父级、依赖提供者、epoch、在途操作与Faulted原因。F8 查看角色规则、实际请求提示词与工具快照；F7 查看压缩范围和来源摘要值，不删除原始对话

工具卡片区分执行中、完成、取消和失败。对话中的长工具结果默认折叠，并解析文件内容中的换行；F5 展示参数、有界进度和完整保留的适配器结果。F6 比较最近补丁的预期内容和替换内容，用于显示前后差异

对话滚动使用 Ratatui 实际换行后的行数，自动跟随底部时保留最终回复和完成或失败状态。执行期间区分生成、工具调用、等待交互及上下文压缩，压缩不伪装成空闲

## 自定义按键

默认不绑定 F1～F4，保留给终端或外部程序。自定义配置中的 agents、tasks、inbox、runtime 动作与 Alt+1～Alt+4 使用相同语义

```json
{"global":[{"keys":["Ctrl+j"],"action":"edit.newline"},{"keys":["F10"],"action":"ui.quit"},{"keys":["Ctrl+p"],"action":"ui.detail.palette"}]}
```

```sh
cargo run -p magumu -- --keys /你的路径/keys.json
```

严格无版本配置支持语义Action、Mode、Buffer局部映射、序列及Hydra，完整规则见[Keymap指南](../../doc/dev/tui/KEYMAP.org)。旧扁平键映射和根version均明确拒绝，未知动作与非法按键属于配置错误

## 绘制与终端保证

正文、代码和差异使用语义颜色，不依赖颜色也能读懂状态标签。合并模型事件，最多每秒绘制 30 次。命令异步执行，耗时工作区操作不阻塞键盘。终端过窄时显示明确的调整尺寸提示

默认配色是宿主内置Catppuccin Frappe。官方theme-module激活后注册latte/mocha/macchiato/legacy；`/theme list`读取当前注册表，`/theme select latte`选择已注册主题。`/theme reload`重新编译当前定义，provider模式下刷新实时提供者；`/theme snapshot`与`/theme group NAME`查询来源与用途。当前注册主题退役时保留用户覆盖与颜色模式，经编译和版本复核回到frappe。用户覆盖、颜色能力及宿主配置入口见[主题指南](../../doc/dev/tui/THEMES.org)

对话中的用户消息和工具调用使用背景卡片，助手正文解析标题、强调、列表、引用、链接、代码和表格。围栏代码使用Tree-sitter支持Rust、Lua、Python、JavaScript、TypeScript/TSX、JSON及Bash；未知语言回退为代码文本。未闭合代码块的流式颜色是临时展示，闭合和最终消息重新校验。解析、载荷校验和长文换行在计算池进行，输入与绘制继续读取已准备画面

组件可提交带样式的[块文档](../../doc/dev/tui/DOCUMENT.org)，工具可提供独立的[结果展示器](../../doc/dev/tui/TOOL_PRESENTERS.org)。屏幕摘要与交给模型的原始结果分开；展示失败不会改变工具终态，F5保留完整原始记录

保留式[Surface显示树](../../doc/dev/tui/SCENE.org)提供Text/Row/Column/Box/Scroll基础节点与原子增量更新。节点只引用组件声明的高亮组，实际配色由独立主题权威提供；内置Document、Markdown、代码高亮、卡片与工具展示通过同一节点布局和单元格绘制底座呈现，换主题不重跑解析或几何计算。组件还可为节点绑定自己注册的Action，点击固定原节点与版本

一次工具调用在对话中只有一张卡片，包含参数、状态、进度与结果。点击卡片再按F5查看原调用的详情和完整JSON；文件内容有行号和高亮，补丁显示差异，进程分开显示stdout/stderr。Markdown表格随窗口分配列宽，窄窗口改为字段列表。非跟随阅读位置按块保存，上方卡片变高时不会强行拉回底部

单个代码块的Tree-sitter着色预算为64KiB；超过后保留完整源码并使用普通正文色，不截断原文。长代码仍可滚动和流式追加，不能把这种预算回退描述成大代码块已经完整语义着色

普通输入不重新枚举命令或投影未改变的历史；内容按快照版本与提供者代次失效，段落画面按窗口视口缓存。内容准备由独立任务执行，键盘和已准备画面不等待扩展投影；退出会取消并回收任务。性能基准可显式运行`cargo test -p magumu_tui --test input_latency -- --ignored --nocapture`，输出按键、准备和绘制的P50/P95，不使用机器相关耗时作为功能测试门槛

明确退出时先恢复终端，随后请求应用根停止并排空已接受操作。界面组件关闭不直接调用agent.shutdown；应用宿主负责最终组件退役和Journal提交。panic hook 与RAII守卫在错误或panic路径恢复raw mode、粘贴模式、备用屏幕和光标，终端恢复不表示业务清理已成功

内容、编辑器、候选策略和命令都通过共享core的[结构化协议](../../doc/dev/tui/PROTOCOLS.org)调用。
`ui.commands/v3`注册的命令进入斜杠候选与快捷键路由；全局面板读取ui.actions/v3。
命令名Tab/Enter只填词；参数菜单默认没有主动选中项，正常Enter仍提交，
Tab或方向键主动选择后Enter才填参数。接受只替换当前参数，支持Unicode路径及引号。
公共处理器只返回Execution::Notice；卸载撤销注册与浮窗，保留用户内容和视图。

组件热替换的初始化写入私有UI草稿，提交前不改变旧文本、Surface、用户草稿、窗口焦点或视口。初始化失败丢弃候选；成功时一次切换并保留已有Buffer/Window身份。候选期间用户编辑或窗口状态改变会拒绝提交，保留用户操作与旧提供者，不重放Run。业务历史和宿主输入不由扩展候选覆盖

自动测试覆盖通用窗口框架、共享编辑和独立视口、浮窗锚定、模态和焦点恢复、Unicode、命令候选，以及真实 Linux PTY 中的多 agent、粘贴、验收、窗口缩放、取消和 panic 恢复

```sh
cargo test -p magumu_tui
cargo build -p magumu
python3 packages/app/tests/pty_windows.py
python3 packages/app/tests/pty_smoke.py
python3 packages/app/tests/pty_approval.py
python3 packages/app/tests/pty_model_error.py
python3 packages/app/tests/pty_long_output.py
```

窗口 PTY 验证共享草稿分割、浮动/关闭、独立 Tab、真实鼠标焦点、模态拦截和尺寸变化。其余 PTY 使用本地模型验证授权、错误和长输出，不调用付费服务
