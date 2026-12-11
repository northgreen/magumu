# 通用窗口框架

WindowOptions 的 border/title/separator/tab_bar/backdrop 只影响画面。
tab_bar 决定页签栏显示；隐藏后保留内容引用与键盘切换，正文收回该行。
Window::has_tab_bar 与 content_rect 统一计算页签及正文几何，绘制、鼠标命中、
光标、滚动与 Scene 共用这些坐标。
共享分割线由 Tile 树预留一行/列，双方 separator 启用才绘制；Header/Status
独立装配。Backdrop::Dim 与 modal 分别管理，多层遮罩只在最高启用层合成一次。

此目录提供宿主自定义内容类型的 Desktop<B>。Ratatui 只提供 Rect，绘制和内容
交互由宿主实现。业务 Snapshot、角色、模型调度和历史持久化归宿主适配层。

跨语言 ID、Viewport、Axis、SplitSize、Anchor、Align、Dimension 和
FloatPlacement 直接派生稳定名义 ComponentValue，身份以 ui.* 为前缀、版本 2；
usize 按受检 u64 映射。Rect 和 Rust 内存布局留在进程内。

- `mod.rs`：强类型身份、Buffer、Window、Tab、TabWindow、视口及浮窗位置
- `desktop.rs`：内容注册、更新通知、内容持有租约、绑定、分割及布局操作
- `membership.rs`：布局继承、成员查询、attach/detach 和局部焦点恢复
- `lifecycle.rs`：跨布局原子预检、全局关闭及内容引用归零回收
- `layout.rs`：横纵二叉分割树、比例或固定尺寸、最小尺寸及只读几何派生
- `focus.rs`：浮动层顺序、模态边界、焦点、锚点计算及从顶层向下命中

## 身份与引用

Buffer 保存内容和版本。Window 保存当前 Buffer、真实内容引用列表 buffer_tabs、
逐 Buffer 视口/选择/阅读锚点、装饰和最小尺寸。所有 Window 使用同一生命周期。
Tab 保存平铺树、浮动栈、焦点和 members；TabWindow 保存该布局中的 mode、
return_focus 与 dock_layout。同一 Window 可出现在多个 Tab，共享内容及视图状态，
每个 Tab 分别调整布局。分割创建新的 Window，后续视口各自独立。

inherit_tab 复制当前布局及成员身份；create_tab 创建空页。同页重复挂载返回
InvalidLayout。attach_tab_window 把现存 Window 以平铺形式加入目标 Tab，已有
布局时左右等分；membership_count 只统计布局成员引用。

detach_tab_window 移除指定 Tab 的窗口及其锚定附属成员，保留 Window 和内容引用。
close_tab 删除布局页并保留成员窗口。零布局引用的 Window 仍可重新挂载。
close_window 全局销毁窗口及锚定附属窗口，从全部 Tab 移除并释放其内容引用。

后台 buffer_tabs 项也持有真实内容引用，列表按首次出现稳定去重。绑定新内容
追加引用，并保存/恢复对应视图；切换清除拖动捕获。close_window_buffer 释放该
Window 的一个内容引用，当前内容被释放时选择剩余列表首项；引用清空则全局关闭
Window。Buffer 的 Window 引用和显式宿主持有租约均归零时，释放路径自动移除
Buffer 并发布一次关闭通知。retain_buffer/release_buffer 成对管理显式租约；
remove_buffer 在仍有内容引用或租约时返回 BufferInUse。

宿主通过 take_closed_buffer_views 排空关闭通知，并沿资源所有者的异步链等待
真实会话回收。候选发布迁移关闭通知和相关租约；业务历史仍由原所有者管理。

## 布局与操作

优先通过 update_buffer 更新共享内容并取得展示窗口失效通知。buffer_mut 是底层
访问，版本推进和失效通知由调用者负责。布局通过 set_layout 和生命周期方法修改。
平铺树恰好包含本 Tab 的每个平铺成员一次。resize 在可用尺寸内分配；空间紧张时
允许零尺寸叶。arrange 只读派生当前 Tab 几何，Window 保留源阅读锚点。

浮窗锚定本 Tab 或本 Tab 的 Window，支持固定/百分比尺寸、对齐、偏移、层级和
模态；锚点校验覆盖成员归属、循环及自引用。模态窗口须可聚焦。模态约束背景
焦点和 Tab 切换，同层之上的合法浮窗可交互。全局关闭预检所有受影响布局，
绑定和内容释放也校验各布局模态边界；预检失败保留原拓扑和引用。

命中先找最高可接收鼠标的覆盖窗口，再由宿主决定焦点。移除焦点成员时优先恢复
有效旧焦点，再寻找合法浮窗或平铺成员；后台 Tab 使用本页焦点状态恢复。

测试见 `packages/tui/tests/framework.rs`，业务适配测试见 `packages/tui/tests/workspace.rs`。
