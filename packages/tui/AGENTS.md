# 多 agent TUI 与窗口框架

## 角色检查

`/inspect roles [current|all]`默认current，使用agent.role_inspection/v1
查询冻结的角色声明、继承链、生效值及来源；Object仅作为内置根展示。
role_inspection拥有搜索、父级导航及角色声明的工具链接，受管查询沿
请求票据校验并响应取消，保留当前焦点。其他角色详情中的声明选择与
当前Agent实际工具启用状态分别标记，检查保持只读。

## 工具检查

`/inspect tools [enabled|all]`默认enabled，经agent.tool_inspection/v1
读取当前Agent的冻结目录。tool_inspection拥有搜索、组成员下钻和Schema
详情；control/tool_inspection负责受管异步查询、取消清理及请求票据复核。
浮窗仅修改展示状态，切离焦点后终结原等待，过期结果跳过当前请求。

## 群窗口

群表单在当前Tab中使用模态浮窗，主题底色复用command.surface与
command.input，外围保留原页面并黯淡。字段直接在表单行内编辑，复用
Editor；内容水平留两格、垂直留一格，小尺寸按可用空间收缩。
关闭表单回收表单内容，
恢复有效旧焦点及原草稿。左侧提供会话与Agents页签；会话以类型化身份
合并Agent和群组，列表焦点的/打开临时搜索，退出后保留最后选中身份。
Agent 条目以两行呈现身份和角色，状态线与列表缓存共用会话状态投影；
配色沿用主题语义组，选中底色由 sidebar.selected 提供。
编辑区的/继续使用原斜杠命令入口。

侧栏标题与空白点击可聚焦，条目点击同时更新选择。内容页签整行位于窗口标题上方。页签的绘制与
鼠标命中共用字素裁剪几何；ui.buffer.select以args.index指定从1开始的
页签序号，沿用ui.buffer.next及ui.buffer.previous的视图保存路径。
序号动作默认无快捷键，Alt+1至4继续选择初始会话的固定默认视图。

`groups/`拥有群列表、消息选择、独立编辑Buffer及群专用表单。
`components/group_control.rs`提供受管导航，app仅解析/group并调用。
群发送在首个await前冻结Window、Buffer、revision、群ID、正文、
提及token和附件输入。成功只清理身份与修订仍匹配的原草稿；
失败保留输入。提及按group_mentions的结构化身份提交，编辑重叠
使token失效，群提及范围排除附件路径解析。普通Agent发送目标保持原语义。
字段操作与消息动作走原全局Action/Keymap；修订冲突保留字段，
显式刷新后重试。后台刷新使用当前快照并保留逐Window选择。
群消息旁的任务卡片投影原Task状态、执行者、审查者、验收条件与修订。

包名 `magumu_tui`，Ratatui 0.30、Crossterm 0.29。UI状态、输入和绘制归专用UI域；
Run内核使用应用的固定工作域，Markdown纯围栏提取复用Application计算池。
生产动态模块及Lua VM继续在compat-native专属执行线程，通过拥有型ABI封包
与原宿主能力和core租约合作；候选回UI域后复核所有者和正文代次。

主题权威在components/appearance，宿主内置Catppuccin Frappe作为默认与退役回退。theme_registry.rs定义ui.theme_registry/v1，统一命名主题注册与列表；官方theme-module激活时注册latte/mocha/macchiato/legacy，回执由宿主随组件生命周期回收。ThemeDefinitions的ui.theme_definitions/v1用于静态导出与装配身份，UI选择读取同一注册表。ThemeSettings配置、命令与受限ui.theme_control/v3共用Appearance，提交复核revision及注册token；退役当前主题保留覆盖与颜色模式，经编译和CAS复核回到frappe。provider为保留名，v2/v3实时快照路径保留。官方色表固定palette v1.8.0及MIT来源；完整契约见doc/dev/tui/THEMES.org

固定结构化组件接口直接使用具有显式稳定身份的ComponentValue DTO，
消费拥有型值。Window、Buffer、公开Desktop因视觉选项及返回能力使用v4；
其余接口以doc/dev/tui/PROTOCOLS.org为准。内部约束见components/AGENTS.md；
终端/监视/默认工作区等接口为v1，Keymap用户文件为严格字段校验的无版本JSONC，
内部DTO与动作协议仍有版本。Bindings文本入口共用composition_config解析器，
from_document消费已解析Value；两者均保留默认合成及quit/cancel安全编译检查

## 分层

- `framework/`：与业务无关的 Desktop、Buffer、Window、Tab、分割树、锚定浮窗、层级、模态、焦点与命中；契约见该目录 AGENTS.md
- `components/`：与agent共用Application的Desktop/Terminal/Input/Bridge、编辑、内容与命令能力；公开/受限Desktop接口属于同一core组件，约束见该目录AGENTS.md
- `DesktopSession`先订阅core发现通知再读取输入/控制提供者，服务图稳定时复用
  已有绑定，调用继续经过core。克隆共享刷新互斥及待退Scope；关闭成功才出队，
  取消观察保留待退项。撤权与陈旧代次触发权威重查，查询中到达的通知留待下轮。
- `../tool-presenter/`：真实只读工具展示、拥有型Document协议与代码着色的共享实现；内置与FFI共用同一生成客户端，TUI保留宿主原生转换与权限目录。`../tool-presenter-module/`只导出完整组件工厂
- `workspace/`：agent 内容到框架的适配、默认 Tab 装配、窗口操作、输入及光标缓存；契约见该目录 AGENTS.md
- `render.rs`：prepare负责内容/候选/视口更新，render仅接受只读Ui，按Desktop布局绘制，不await服务或写入状态
- `diagram/`：独立Mermaid renderer、结构化DTO、源码切换与受限纯Rust worker；生命周期/预算见该目录AGENTS.md，用户指南doc/dev/tui/MERMAID.org。构建应用时同时构建magumu-diagram-worker并放在可执行文件旁
- 协议DTO、校验、figurehead布局及平台限额实现唯一位于`../diagram-worker/`；本crate启用其`component` feature生成稳定ComponentValue描述，独立worker默认不依赖组合内核/agent/TUI
- `render/content.rs`：将运行时快照投影为 Buffer 的正文、列表或交互页；同一 Buffer 在一帧只构造一次，未展示的内容不构造
- `components/content.rs`：可见内容跨批次按 Buffer 续跑；每次尝试前推进
  起点，失效重启仍给队尾机会。首次正文优先，后续保持公平；提交继续
  核对 revision、正文代次、提供者及准备租约，隐藏目标回退可见首项。
- `render/wrapped.rs`：按Buffer/宽度/分页缓存逻辑行→屏幕行前缀索引，原始行未变时复用换行计数；只把可见附近逻辑行交给原Paragraph绘制，不能每次滚动从历史开头重新排版。prepare后只保留可见视口的索引
- `render/markdown/highlight.rs`：围栏提取按owner、完整正文及live缓存，
  空结果也复用；最多32项、1MiB，计入队列容量和正文及结果堆容量。
  prepare首次等待前冻结释放代次，owner释放后在途结果仅供本批使用。
  纯解析缓存独立于提供者身份，语法调用仍逐次复核core授权及提供者代次。
- `render/completion.rs`：命令候选 Buffer 的绘制，几何由锚定输入 Window 的框架浮窗提供
- `render/palette.rs`：Action 面板顶部为带边框的单行输入框，下方为候选面板；所有宽度均上下排列，输入焦点和执行仍归 command_panel
  同一 Tab 重复打开命令面板时复用原窗口、查询和选择，关闭后返回原焦点。
- `feedback.rs`：单调时钟驱动六点盲文帧和工具耗时，执行时按约10fps绘制输入上沿，等待及终态保持静态反馈；动画沿只读绘制路径更新
  工具单项返回后冻结耗时并保留“等待同批工具”卡片，完整结果随后由
  批次事实提交。资源确认显示“等待资源确认”；输入上沿优先显示仍在
  执行的调用，随后显示等待项，耗时沿用宿主单项返回时间。
- `notifications.rs`：提醒在右上角留一格间距的圆角边框浮层中显示，
  最多三条；内容行保留原导航，边框点击保持焦点。
- `Ui::notify`统一接收Debug/Info/Warning/Error，气泡与`/messages`共用
  有界内存历史；Debug只进入列表。`ui.messages`动作与命令打开同一消息
  Buffer，历史更新后保留窗口身份和阅读位置。历史最多256条、单条16KiB，
  超长正文明确标记。公开`ui.notify/v1`接收强类型level/text，经原core
  授权调用；业务跳转目标由宿主生成。顶部状态横条已由气泡替代。
- `lib.rs`：有界异步命令提交和输入/事件/时钟循环；终端由TerminalHost组件持有与恢复，退出UI不直接关闭agent
- `input_dispatch.rs`：输入按有界FIFO逐项调用受管服务，主循环继续收键与绘制；
  超额输入明确反馈，退出键优先取消队列观察并走原关闭链。正文增量独立调度，
  排版准入繁忙通过按需250ms计时器重试，静止画面沿用原维护心跳。
- 运行期心跳的终端轮询与撤回输入后的快照获取由独立任务推进，主循环接收完成事件；
  撤回按确认顺序回填并核对原Agent/Buffer身份，等待期间新增草稿继续保留。
  内嵌终端组件持有后台回收任务，在组件关闭时排空；输入路径只调度回收。
  场景缓存核对树身份与修订，减少Buffer附属变化触发的无关布局失效；输入和正文
  变化继续沿完整准备流程。
  权威快照经工作域内的受管客户端解码，以Owned数据回传；UI用单槽票据调用原Control
  提交，避免再次把完整快照转换为Value树。旧快照及取消后遗留数据由后台释放，
  对应代码租约保留至实际释放完成。
- `run_in_application` 与 `run_bootstrap_in_application` 接收UI本地应用视图和拥有型
  数据；后台Client及Manager留在其创建线程。DesktopSession记录真实线程身份，
  输入与绘制检查线程亲和。交互宿主同时隔离core控制线程，受管按键调用可在后台
  同步计算期间继续完成；专用UI域单独持有并在应用关闭时排空及join。
  启动事件泵与业务循环使用同一EventStream和有界InputDispatch，交接时转移
  在途调用及已接受命令。启动期间的粘贴、鼠标和按键沿受管路径推进；
  慢调用或在途绘制期间继续轮询退出，等待超过250ms显示输入排队反馈。
- 启动在同一Application、Desktop及Terminal中先显示基础可信主UI首屏，再以
  深色模态浮窗提供项目信任的三选择。项目来源获批后进入装配；保持受限或关闭
  确认窗时继续使用基础UI。初始化经受管异步流程推进，等待及失败在UI反馈，
  绘制与主循环保持响应。取消和退出释放在途启动任务，再沿原所有权链关闭。
  图片、语言及提供者按其来源授权装配；首次装配前后保留来源一致性检查。
  运行期配置采用启动快照；文件修改后窗口、Agent、会话与草稿继续保留。
  指令检视只读当前Agent启动时冻结的来源，新Agent读取当时最新指令。
  启动生命周期回归入口为`tests/startup_lifecycle.rs`及app的真实PTY脚本
- `components/terminal/backend.rs` 在实际差异迭代器为空时跳过后端绘制，
  并合并已成功应用的相同光标状态，避免静止画面输出颜色复位/隐藏光标序列。
  非空差异使光标位置缓存失效，外部编辑器恢复时同时失效位置与可见性；
  宽字清尾使用可缓存的真实宽度标记，相同内容帧再次提交产生零单元格差异
- `keys.rs`：全局动作、窗口前缀、焦点窗口和具体内容的输入路由
- `state.rs`：业务快照、调度命令和文件附件；View 是业务默认视图，不能与框架 Tab 混用
- `state.rs::Pane.attachments`：编辑Buffer共享图片草稿，不属于Window。Alt+v触发异步edit.paste_image，先读取平台MIME、有界回收进程，返回复核原Window/Buffer。Alt+Backspace删末张，Esc取消在途读取保留草稿，Ctrl+C清空非空草稿；提交CreateTaskWithContent后转移引用。附件预览由Terminal持有，正文只含描述和引用；未提交草稿不落Journal
- `editor.rs`：共享文本编辑器和字素簇布局；实际绘制与光标定位使用同一硬折行规则
- `bindings.rs`、`commands.rs`：物理按键映射、拥有型命令描述和窗口局部候选状态；生产目录来自core注册服务，默认描述仅由内置命令提供者发布
- `task_controls.rs`：任务用户命令与全局动作的类型化参数入口，采用当前选中节点的真实身份与修订；用户操作见 `../../doc/dev/tui/TASKS.org`
- `command_syntax.rs`重导出agent共享语法；/yolo、/approve、/permission的声明与执行属于权限组件，可信PermissionControl由内置适配器注入，UI只登记与呈现

## 交互不变量

显式业务性能采样为 `tests/performance_baseline.rs` 和同名子目录，
先构建测试映像，再由 `scripts/performance_native.py` 在校准期间执行。
公开受管输入、Prepare、绘制与快照/Journal路径各保留100个原始样本，
校验和关闭位于计时之外，详情见 `doc/dev/PERFORMANCE_BASELINE.org`。

localization::View将稳定Message/Arguments投影为界面文案；命令名、键位匹配树、
协议、工具/模型正文及角色提示词保持原身份。ContextStatus.source为ContextOrigin，
禁止通过显示文字推断来源。切语言保留正文投影、工具卡、Markdown/高亮/几何缓存，
只更新含译文的列表与chrome；localization_cache.rs量测12,000行历史的零解析增量。
外部编辑器Failure保留于DesktopSession::editor_failure，译文外壳包含原始诊断，
不能转成InvalidTransition字符串。用户说明见doc/dev/app/LOCALIZATION.org

Alt+1～Alt+4 将四业务 Buffer 绑定到固定初始会话 Window，保持当前焦点、Tab 和
布局；目标销毁后提示缺失，detach 保留目标身份。F1～F4
默认空闲。Ctrl+W 是窗口操作前缀，v/s 分割、w 切焦点、c 全局关闭 Window、
f 浮动/平铺、t 继承当前布局新建 Tab、n/p 切 Tab、i 聚焦输入、m 打开模态
收件箱。Ctrl+D 始终可退出，即使已进入窗口前缀或模态窗口。

布局由 Action/Keymap 操作，查询 `/buffers` 保留内容与窗口管理页。
`/quit` 与退出键位共用 `ui.quit`，退出沿原运行时关闭链排空。
普通创建语法为 `/agent 名称 [角色] [模型] [工作区]`；省略角色时使用
可信宿主经 DesktopSession::configure_default_role 冻结的启动默认角色，
显式角色和恢复快照保持原身份。配置字段及跨语言 DTO 维持原形状

默认一个 Tab，初始会话 Window 持有 Conversation、Tasks、Inbox、Runtime、Mail 五个
Buffer；所有 Window 平等。Window 保存内容引用和逐 Buffer 视图；Tab 保存成员、
布局形态和焦点。同一 Window 可跨 Tab 复用；分割产生独立 Window。
关闭 Window 全局移除并释放内容引用，detach 仅移除指定 Tab 的成员位置。
零布局引用保留 Window 供重挂载；零内容引用关闭 Window，Buffer 最后有效引用
释放后自动关闭。平铺/浮动转换保留身份，布局与 agent 身份分别管理。

只有焦点编辑窗口能修改草稿或接受粘贴。只读窗口不能悄悄把文字写进隐藏的输入。全局动作先处理，随后遵循模态范围和当前焦点；鼠标从顶层向下命中，非焦点型候选浮窗可接收点击但不夺走键盘焦点。浮窗关闭后恢复有效旧焦点

斜杠候选覆盖命令词及语法声明的当前参数，命令名Tab/Enter只填入；参数默认无主动选择，普通Enter提交，↑↓主动选择后Enter只填入。Esc关闭且保留草稿。UTF-8范围含原始引号，行中替换保留参数外字节。RawTail不解释选项或反斜杠；普通prompt的@路径共用范围/候选机制。状态按Window/Buffer保存，候选为非模态锚定浮窗。

Alt+x/F9及Browse冒号打开独立Action面板，以ui.actions/v3的name/id/description
模糊筛选global动作，输入Action ID :: JSON，Tab补全、Enter执行、Esc恢复焦点。
面板查询保存在独立Buffer，以无边框阴影浮层展示，原agent草稿保持原文。
Descriptor为v3，handler方法仍为v2；参数和执行失败统一进入消息气泡，
嵌套失败沿提醒revision核销一次。前台/后台消息与授权均走同一通知入口；
Linux受管notify-send/gdbus缺服务时须提供可观察反馈。

鼠标按下仅记录待选锚点，单击及零位移拖动保持Browse，首次有效移动才进入Visual。
Window显式buffer tabs通过Alt+Left/Right切换，位置与选择按内容归Window保存；
隐藏引用也须参与删除检查，保存/恢复均清除dragging。
embedded_terminal按terminal配置经共享Application/core装配，默认关闭。
Alt+t打开，Ctrl+]/Ctrl+5释放输入，Alt+Enter捕获，Alt+Delete关闭进程；
Ctrl+c捕获时交给内部程序，Alt+x保留全局面板。
关闭最后引用、窗口发布后的关闭及组件退役均须await真实PTY/core回收。

## 绘制与运行时

图片实际预览属于images/与Terminal：可信NativeBlock持ImageRef和六行几何，
单名额计算池做有界解码/缩略/协议准备，Frame只消费成功Kitty缓存。
几何完整可见且未被浮窗遮盖才绘制；Dim层下隐藏，文字复制沿附件描述。
普通扩展须显式取得ui.image_import/v1，向自己已attach的Buffer提交编码字节；
导入复核owner/revision且没有按任意引用读取Store的接口。公开固定shape未变化。
图片配置由configuration/images.rs发布，app目录和Reader同源；用户矩阵见doc/dev/app/IMAGES.org

滚动上限使用scene保留式文本的实际屏幕行索引；宽字完整折行，不能用字符宽度除以行宽估算。工具正文默认折叠，完整保留结果在工具 Buffer 中。Run 的生成、压缩、工具、等待、完成和失败分别展示，失败不能仅显示为空闲

滚动事件提交前必须使用同一换行索引夹紧上下边界，不能等异步Prepare才纠正：终端会在Prepare前绘制，越界视口会产生回弹闪动。键盘/鼠标共用scroll_window；边界无位移保留follow状态，回到底部同步恢复跟随。增量运算使用足够宽整数，极端delta也不能溢出

滚轮直接按当前视口移动，反向立即生效，并撤销命中窗口的旧动画目标。
只有翻页经workspace/motion累加动画目标；scroll_window保留即时语义。
正文滚轮使用独立视口通知，绕过命令/补全查询与完整内容Prepare；列表选择仍走
原内容刷新。两种通知独立，滚轮不能吞掉并发的正文、主题或组件更新。
动画只推进Window展示行，follow按目标意图更新，Prepare在活动期保持显示/目标分离。
布局提交同时恢复展示及目标源锚点；生产30fps循环只在运动存在时启用动画分支，
prepare_scroll只paint已有正文和准备Surface，不重新请求正文组件。
虚拟时钟测试见smooth_scroll.rs，真实轨迹见packages/app/tests/pty_smooth_scroll.py

先订阅再取快照，事件缺口时重新同步。最多每秒绘制 30 次，不乐观宣称业务成功。Ctrl+C 的取消使用 CancelCurrent，不依赖旧 agent.current 快照。窗口操作只改变界面，不创建模型任务

连续TextDelta按事件sequence在每帧批量应用到只读业务副本，不为每个正文片段重新传输完整Snapshot。批次先整体检查连续性及Run存在性；旧事件忽略，缺口/丢事件/结构变更重新获取权威快照，不能部分修改后报错。正文增量只使对应agent会话与顶栏失效。历史消息的排版缓存按内容比较未变前缀，不能只依赖消息数或context_revision；同sequence权威快照仍可替换内容

正文Prepare运行期间冻结展示副本，TextDelta/ToolProgress继续进入原4096事件/
8MiB有界邮箱；准备结束后批量应用。结构变化只保留最新权威恢复票据，恢复也
等当前准备完成，避免25Hz持续使每份候选过期。Actor/Journal持续完整消费，
终态仍通过权威快照提交；邮箱溢出/序号缺口保持原恢复路径，输入始终可处理。

权威快照返回时按sequence核销已经覆盖的已知事件，不能只因恢复票据变化
再次拉取整份Snapshot。丢事件和命令确认另用不确定票据，始终保留再次恢复；
快照提交与Prepare共用展示闸门，保证当前正文有稳定计算和提交窗口。
后台读取快照期间仍可准备旧展示副本，输入及Agent切换继续刷新；
候选先登记原caller票据及代码租约，取得闸门后才经Control提交。
增量应用与已有Prepare请求交替推进，持续流量保留正文和chrome的准备机会。

ToolProgress共用连续增量通道，要求唯一在途调用owner；ID歧义、终态或序号缺口回读快照。仅更新有界展示副本及关联会话/工具详情，达到展示上限后仍接收事件并推进sequence，完整业务结果保持原路径。提供者图监视订阅core发现通知；100ms轮询只保留外部主题revision与本地展示目录修订检查

模型、邮件、工具和粘贴内容均为数据，不能作为原始控制序列输出终端。附件经路径和大小检查。诊断日志只记录窗口/Tab/Buffer 身份和动作，不写草稿或对话正文

正常与 panic 路径恢复 raw mode、括号粘贴、鼠标模式、备用屏幕和光标。MAGUMU_TEST_PANIC 仅用于调试构建的恢复回归

## 验证

`cargo test -p magumu_tui` 覆盖框架、共享编辑、独立视口、模态、候选、默认布局及缓冲区绘制

源码入口的`//!`说明模块职责与状态归属；公开类型/方法的`///`说明坐标单位、
版本/owner边界、结果与错误。异步准备只能传拥有型数据，提交复核应就近注释；
不能用文档承诺代码没有实现的回滚、取消或跨平台验证

公开接口文档可独立检查，不依赖应用PTY或付费模型：

```sh
RUSTDOCFLAGS='-D warnings -D missing-docs' cargo doc -p magumu_tui --no-deps
cargo test -p magumu_tui --doc
cargo clippy -p magumu_tui --all-targets -- -D warnings
```

构建 app 后运行：

```sh
cargo build -p magumu
python3 packages/app/tests/pty_windows.py
python3 packages/app/tests/pty_window_wrap.py
python3 packages/app/tests/pty_smoke.py
python3 packages/app/tests/pty_approval.py
python3 packages/app/tests/pty_model_error.py
python3 packages/app/tests/pty_long_output.py
python3 packages/app/tests/pty_stream_scroll.py
```

显式性能基准：`cargo test -p magumu_tui --test input_latency -- --ignored --nocapture`，同时验证稳定输入和流式大历史滚动，不把机器速度用作功能测试门槛。streaming_scroll.rs及真实SSE PTY验证用户回看时锚点不跳、回到底部正文完整

PTY 使用本地配置和回环模型，不依赖用户配置或付费服务。当前实际验证平台为 Linux，不宣称 Windows PTY 已验证

窗口与smoke测试通过pyte维护真实VT屏幕，依赖见packages/app/tests/requirements.txt。不能把移除ANSI后的增量字节串当作当前屏幕，任务验收须等待最新任务修订在屏幕上可见
