# 通用窗口框架

WindowOptions的border/title/separator/backdrop只影响画面。Window::content_rect
统一计算正文坐标；缓存、滚动、命中、光标及Scene均须使用它。共享分割线由
Tile树预留一行/列，双方separator启用才绘制；Header/Status不参与分割线
Backdrop::Dim与modal互相独立；多层遮罩只在最高启用层下合成一次

此目录不依赖 magumu_agent、业务 Snapshot 或角色概念。Desktop<B> 中 B 是宿主自定义内容类型；Ratatui 只提供 Rect，绘制和内容交互由宿主实现

跨语言ID、Viewport、Axis、SplitSize、Anchor、Align、Dimension和FloatPlacement直接派生稳定名义ComponentValue，身份以ui.*为前缀、版本2；usize按受检u64映射，不暴露第三方Rect或Rust内存布局

- `mod.rs`：强类型身份、Buffer、Window、Tab、Viewport、浮窗位置与错误
- `desktop.rs`：内容注册、更新通知、Tab/窗口创建、绑定、分割及平铺浮动转换
- `layout.rs`：横纵二叉分割树、比例或固定尺寸、最小尺寸及 resize
- `focus.rs`：浮动层顺序、模态边界、焦点恢复、锚点计算和从顶层向下命中

Buffer 保存内容和版本，不保存窗口几何。Window 引用 Buffer，保存视口、光标、选择、边框、标题和最小尺寸。Tab 管理平铺树、浮动栈及焦点。关闭 Window/Tab 释放视图，不删除 Buffer；仍有引用时 remove_buffer 返回 BufferInUse

Window可显式声明buffer_tabs，按首次出现稳定去重；逐内容视口、光标与选择
归该Window保存。切换清除拖动捕获，合法选区可恢复；隐藏页签也计入Buffer引用。
关闭最后引用时发布宿主可排空的通知；staged转live须迁移关闭通知所有权，
让终端宿主能够await真实会话回收。框架只报告视图事实，进程生命周期由宿主负责。

优先通过 update_buffer 更新共享内容并取得所有展示它的失效窗口。buffer_mut 是底层可变访问，不自动提供内容变更通知。布局只能通过验证过的 set_layout 和生命周期方法修改，不返回可变拓扑引用

平铺节点恰好包含本 Tab 的每个平铺 Window 一次。分割保留 Buffer、初始视口和装饰，后续视口独立。resize 在可用尺寸内分配；空间不足时允许零尺寸叶，不越界或 panic

浮窗可以锚定 Tab 或同 Tab 的 Window，支持固定/百分比尺寸、对齐、偏移、层级和模态。拒绝跨 Tab、循环、自引用锚点；关闭锚定父窗口连带关闭附属浮窗。模态窗口必须可聚焦。模态限制背景焦点和 Tab 切换，但同层之上的合法浮窗仍可交互

命中首先找最高可接收鼠标的覆盖窗口，再由宿主决定是否可聚焦，不得穿透非焦点浮层。关闭浮窗优先恢复仍有效的旧焦点，再寻找可用浮窗或平铺窗口。非活动 Tab 的焦点恢复不能依赖当前活动 Tab

框架不保存业务历史，不调度模型，不直接读终端，不安装全局订阅器。测试见 `tui/tests/framework.rs`，业务适配测试见 `tui/tests/workspace.rs`
