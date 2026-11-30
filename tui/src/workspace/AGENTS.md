# 窗口框架的 agent 适配

Buffers管理页按Tab窗口和用途内容分区，搜索文本属于管理Buffer；每行保存
真实Window/Buffer/Tab目标。刷新按身份保持选择，目标消失保留失效项并拒绝操作。
Enter聚焦窗口或在原父视图打开内容，Delete只关闭窗口，内容保留；动作统一经
ActionRegistry和buffers模式键位。普通字符用于搜索，选择/搜索状态相互独立

- `mod.rs`：AppBuffer、BufferKind、默认 Tab/窗口装配、每个 agent 的会话/输入/候选 Buffer 身份、共享内容绑定
- `focus.rs`：窗口焦点与业务选择同步、默认视图切换、agent 切换、编辑器操作缓存
- `windows.rs`：供 Action 调用的窗口分割、浮动平铺转换、浮层和 Tab 创建
- `input.rs`：共享文本修改的光标重定位、粘贴、鼠标及候选浮窗生命周期
- `motion.rs`：Window/Buffer/Scroll私有目标与显示运动，单调时钟由宿主注入；
  数学状态机在../scroll_motion.rs，键位文件scroll设置由configuration/scroll.rs声明

会话和编辑内容由 agent 对应 Buffer 持有；任务、收件箱、运行时和概览等是共享 Buffer。工具详情、差异、摘要、提示词属于对应 agent 的内容，Window 不直接拥有这些业务记录

实际光标、选择、滚动和跟随状态属于 Window.viewport。共享编辑器中的 cursor 与候选对象只是当前焦点窗口的操作缓存；切焦点前保存，切换后恢复。编辑通过 edit_before/edit_after 或 insert_text 传播，按 UTF-8 边界重定位其他视图及已保存视图的光标，不能直接修改后台 Window 的光标来同步共享文本

切换同一窗口展示的 agent/Buffer 时保存旧视口；关闭窗口清理视口缓存但不删除内容。只读窗口必须拒绝文字编辑与粘贴。候选浮窗锚定当前编辑窗口，随尺寸重排，点击只完成命令词，不创建任务。关闭父编辑窗口时附属浮窗由框架回收

初始装配提供 Agents、Tasks、Inbox、Components 四个默认 Tab；新增 Tab 只引用当前 Buffer，并附加共享概览和状态窗口，不绑定某个 agent。布局当前为进程内界面状态，不写入业务 Journal，不暗示重启后恢复窗口排列

布局操作通过 Action/Keymap 执行；查询 `/buffers` 打开管理页。
调度命令仍经业务协调器确认。窗口相关 tracing 事件只包含数值身份、形态和状态，
正文、草稿和命令参数留在业务层

段落换行计数按Buffer revision/宽度/页选择缓存；可见窗口的段落单元格按Buffer身份、版本、几何和独立视口缓存，全部在prepare更新，render只读。resize/滚动重建画面，不重新调用未变化内容的提供者；隐藏窗口的画面缓存释放，草稿/业务内容保持不变
