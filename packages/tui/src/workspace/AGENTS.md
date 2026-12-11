# 窗口框架的 agent 适配

- `mod.rs`：AppBuffer、BufferKind、默认布局、Agent 的会话/邮件/输入/候选身份及绑定
- `focus.rs`：焦点与业务选择同步、默认窗口业务切换、agent 切换及编辑器缓存
- `bootstrap.rs`：未绑定启动内容及首次权威快照的原地接管
- `windows.rs`：分割、浮动平铺转换、浮层、布局继承及 Window/Tab/内容引用关闭
- `buffers.rs`：内容与窗口管理页、真实目标身份、选择保持及重新挂载
- `input.rs`：共享文本修改的光标重定位、粘贴、鼠标及候选浮窗生命周期
- `motion.rs`：Window/Buffer/Scroll 的目标与显示运动，宿主注入单调时钟；
  数学状态机在 `../scroll_motion.rs`，配置由 `configuration/scroll.rs` 声明

## 默认装配与内容切换

初始只有一个 Workspace Tab，包含概览、状态、agent 列表、会话及输入窗口。
初始会话窗口持有 Conversation、Tasks、Inbox、Runtime、Mail 五个真实 Buffer 引用，
后台项也计入内容引用。所有 Window 平等，Alt+1～4 对应 ui.view.agents/tasks/
inbox/runtime，通过 default_view_window 固定初始会话 WindowId，将业务 Buffer
绑定到该目标，使用其自身 agent 上下文，保留当前 Tab、布局及焦点。目标销毁后
返回 InvalidTransition 并反馈缺失；detach 保留目标身份，切换保持布局引用。
显式绑定新内容追加引用。普通会话导航替换对应窗口记录的会话或输入槽，
复用目标 Buffer；已存在的显式标签直接激活，保留原替换槽及标签次序。
Alt+Left/Right 沿焦点窗口的内容列表切换。Mail 独立投影邮件线程，分页与展开
保存在各 Agent 的 Mail Buffer。会话正文专注历史与执行结果。
WindowOptions.tab_bar 决定页签栏显示，默认输入窗口关闭，内容引用继续保留。

空快照使用独立的未绑定会话、邮件、编辑及候选 Buffer，agent 为 None，
agent_buffers 保持为空。首次权威快照先原地接管这些内容，再创建其余
agent 的 Buffer；保持原 BufferId、WindowId、草稿、选区、焦点和跨 Tab
引用。重复快照沿用已有归属。数字 0 可作为真实 agent ID，启动阶段使用
显式未绑定状态；普通 bind 的多标签行为保持原样。

会话和编辑内容归对应 agent 的 Buffer；任务、收件箱、运行时及概览等为共享
Buffer。工具详情、差异、摘要和提示词归对应 agent 内容。Ui.view 从焦点绑定的
内容类别派生；详情、编辑等类别使用 Agents 回退。agent 身份依次取焦点内容、
Window 保存的 agent 上下文、目录选择。会话导航同步默认输入 Window 的 Agent；
默认输入中的 Agent 导航同步初始会话 Window 当前的 Conversation 或 Mail 页；
后台另一 Agent 页同时替换，保留五个页签的顺序与引用数量。
额外编辑分屏沿用自身 Agent，已有草稿与附件始终保存在各 Agent 的 Buffer 中。
目录的键盘、点击和滚轮选择统一绑定初始会话与默认输入 Window，保留焦点、Tab
和布局；目标缺失明确反馈，detach 保持目标身份，其他分屏继续保留原内容。
两处窗口绑定在提交前统一预检，模态冲突保留原选择与发送目标。
编辑器先查找已显示的目标内容，再复用当前 Tab 的初始输入窗口；模态内
及初始输入窗口缺席时沿显式浮窗路径打开。窗口保存回切内容及阅读状态，
关闭内容、销毁最后持有窗口或移除 Agent 时释放相应缓存引用。

新增 Tab 继承当前布局及已有 Window 身份，随后分别调整各 Tab 的成员和布局。
共享 Window 在各 Tab 使用同一内容绑定和逐 Buffer 视图状态；分割产生新的
Window 和独立视口。布局保存在进程内，业务 Journal 单独恢复历史。

## 视图与生命周期

实际光标、选择、滚动和跟随状态归 Window，并按 Buffer 保存/恢复。共享编辑器
中的 cursor 与候选对象是焦点操作缓存；切焦点前保存，切换后恢复。编辑通过
edit_before/edit_after 或 insert_text 传播，按 UTF-8 边界重定位其他视图及已保存
视图的光标。只读窗口拒绝文字编辑与粘贴。候选浮窗锚定当前编辑窗口，随尺寸重排；
命令词点击只完成词项。父窗口全局关闭时，框架连带回收锚定附属窗口。

ui.window.close 全局销毁 Window，从全部 Tab 移除，并释放其所有内容引用及局部
缓存。ui.window.detach 只移除当前 Tab 的成员及锚定附属成员；零布局引用仍保留
Window 与内容。ui.tab.close 关闭当前布局页，保留成员窗口供重新挂载。
ui.buffer.close 释放焦点 Window 当前内容引用；剩余内容按框架规则恢复，最后
引用释放时全局关闭 Window。Buffer 最后有效内容引用和显式持有租约释放后自动
关闭，宿主沿原异步资源链排空。布局引用数量与内容引用数量分别维护。

## 内容与窗口管理页

`/buffers` 按 Tab 成员、未挂载窗口和用途内容列出目标，每行保存真实 Window/
Buffer/可选 Tab 身份。搜索文本归管理 Buffer，普通字符用于筛选；选择与搜索
分别保存。刷新按目标身份保持选择，已消失目标保留失效行并拒绝操作。

- Enter → `buffers.open`：关闭管理浮窗后，已挂载窗口行切到记录的 Tab 并聚焦；
  未挂载窗口行通过 attach_tab_window 平铺挂载到当前 Tab 并聚焦；内容行绑定到
  返回的父窗口
- Delete → `buffers.close`：全局关闭选中的窗口；内容行要求选择窗口行
- `ui.window.detach` 作用于焦点 Window，可从全局 Action 面板调用或自定义绑定

管理页当前默认键位是 Enter、Delete、Backspace 和方向/翻页键。detach、关闭 Tab
及关闭当前内容引用均通过独立 Action 提供，使用全局面板或自定义按键调用。

布局操作经 Action/Keymap 执行，调度命令仍经业务协调器确认。窗口 tracing 仅记录
数值身份、形态和状态；正文、草稿和命令参数归业务层。

## 准备与快照

段落换行计数按 Buffer revision/宽度/页选择缓存；可见窗口的单元格按内容身份、
版本、几何及独立视口缓存。prepare 更新画面，render 只读。resize/滚动复用有效
内容投影；隐藏窗口释放画面缓存，内容由真实引用保活。

`components/snapshot.rs` 导出 DesktopSnapshot v3、WindowSnapshot v3 和
TabSnapshot v3。WindowSnapshot.tabs 列出全部布局引用，空数组表示未挂载；
buffers 列出当前及后台内容引用，buffer 是当前内容。TabSnapshot.windows 使用
TabWindowSnapshot v1，记录 Window 身份及本页 floating，focused 保存本页焦点；
桌面 active 与 focused 表示活动布局和当前合法焦点。正文布局元数据来自已准备
缓存及当前布局的只读几何。
