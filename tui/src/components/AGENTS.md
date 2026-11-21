# TUI能力组件

装配闭包只克隆具名实现并转交，不在provide/provide_bundle/Object::export中嵌套展开注册、清理和整份方法分派。资源释放写成具名函数，明确原owner与当前绑定；每种Buffer操作独立方法，不以压成一行规避函数拆分。格式检查通过不代表结构可读

action_registry.rs是ui.actions/v1独立目录，动作实现归提供者；action_dispatch.rs统一键盘/命令的语义执行、参数/公开版本/代次检查。可信本地操作不RPC；外部按键动作由目录监管后台任务、同视图非重入，退出回收。旧异步失败只取消原输入generation，不干预新Hydra

keymap.rs是ui.keymaps/v1独立组件，定义权威在keymap/registry.rs；Desktop只持编译快照及InputState。keymap_buffer.rs只允许获授Buffer局部注册、限定命名空间及buffer_view Hydra，不能借注册获得全局控制权限。生命周期回执撤销动作/局部贡献，保留用户定义；同名新实现须重新验证公开版本和参数，排队旧调用保留原代次

公开ui.desktop只授予扩展Buffer创建/操作，不提供全局snapshot或宿主清理通知。全局快照、输入、候选撤销和命令执行归受限desktop_control/command_control，不能在公共契约中重新导出

内置/yolo和/approve经相同CommandRegistry→Action路径，范围默认提交窗口当前agent，可显式--agent ID/--workspace。正则保留参数尾部原文，不做shell引号解析；/approve list使用只读帮助浮窗以免多行规则被状态行裁切。状态栏显示当前agent有效YOLO及规则数，所有策略修改经Coordinator写盘确认

输入热路径不重新枚举命令：目录注册完成后及撤销时发commands_dirty/commands_changed，提供者监视补齐换代失效。通知失败必须保留注册undo。内容投影按业务快照generation、Buffer/query和提供者epoch缓存；重绘/resize/普通文字不使未变历史失效。新Snapshot即使sequence相同也增加generation

主事件循环用JoinSet监管单个异步Prepare，仍可收键和绘制已准备内容；退出前取消并回收准备任务。迟到内容继续校验输入revision/Buffer revision/epoch。每次外部编辑/投影的Scope仍显式清理，不能为了复用作用域而把插件回执长期累积

完整快照同步也由独立JoinSet管理，refresh_ticket保留等待期间的新事件；退出前回收。Snapshot编解码、大于64KiB的输入解码、Markdown/工具摘要、原生载荷校验与换行索引在计算池执行，UI线程只收键、提交已校验结果和绘制可见行。不能仅spawn_local CPU工作便称其不阻塞收键

tool_presenters.rs及其registration.rs提供独立只读展示目录：注册须持bindings.rs签发的ui.tool_binding能力并核对当前提供者，ToolExecution.tool_generation持久化原代次；绑定只describe，不授予execute，保留清单UI组件不能依赖agent.*的边界。展示者只接收匹配调用数据。100ms观察超时后使用默认摘要并负缓存，不能改变工具终态；已校验Document在计算池转为共享块，投影时不再解析JSON/颜色。卸载清除展示缓存和历史排版缓存，不删除业务记录

注册核对Object.originates_from，而非外层owner_identity：动态语言会增加业务代次保护，但保留宿主能力的签发来源。仍需pin_live_owner、真实目录契约与当前提供者匹配，不能只比较描述或可伪造字符串。preparation按compact/detail分别缓存，content_version只是快照内容标识；detail始终附加原始记录，默认展示不读取工作区或执行工具。嵌套块最多8层（工具预留宿主层后7层），表格最多32列/4096行，原生/外部路径保持同样边界

ToolExecution.tool_session隔离不同宿主运行；generation会在新进程中复用，不能只看数值相同便解释旧记录。缺少或不匹配来源标签的记录只走内置展示，这个标签不具备授权作用。工具动态加载成功前调用Tools.ready发布目录与原服务包装，不执行工具，允许UI伴随组件在首次调用前取得绑定

生产TUI与agent共享composition_host::Application；这些服务必须在LocalSet内调用，不创建第二个Runtime

appearance.rs提供独立高亮声明与主题权威：ui.highlights/v1只接受name/purpose并登记调用者清理回执；ui.theme/v1只读，ui.theme_control/v1为受限原生宿主能力。theme_control不得经普通清单requires授予；这些基础接口不能被service目标覆盖。主题在计算池完整编译后按expected revision原子替换，不修改节点/Buffer版本

theme_provider.rs是独立默认配色组件，ui.theme_provider/v1只返回主题JSON，允许UI服务目标替换。appearance/source.rs在现有提供者监视器置脏后才读取目录；按尝试过的原BindingId负缓存，编译后再次核对提供者代次，避免退役结果覆盖新主题。普通按键不查询目录，主题提供者不获得theme_control；卸载保留最后有效配色

surface.rs通过已有Buffer能力导出ui.surface/v1；后台候选树计算前后核对Authority、Buffer revision和原树revision。新内容所有者使用独立Tree身份，但提交成功前保留旧提供者最后画面。组件必须自己声明引用的高亮组，不能内联颜色。Document提交切换出直接Surface所有权，迟到Surface结果不能覆盖它；Document自身适配为同一scene底座的语义Text页，不再走正文Paragraph绘制

scene_actions.rs校验节点click仅引用原内容owner注册的动作；参数Schema在计算池校验，提交前核对原handler身份。鼠标命中使用已展示Layout，click向父节点冒泡；Control只调统一ActionRegistry，不创建第二套执行目录。Target固定原Window/Buffer/场景身份/树revision/owner/公开版本/handler；排队和实际调用前复核，NodeEvent只提供node及revision，不授予业务控制能力。surface.rs具名分离prepare/publish，禁止把新逻辑重新塞入Object::export闭包

- desktop.rs / control.rs：同一个core组件发布ui.desktop/v1和受限ui.desktop_control/v1；Ui是唯一可变状态，公开接口提供Buffer能力，控制接口提交输入、快照、布局与已确认的命令动作
- desktop_service.rs：公开Desktop方法、内容绑定与AttachmentCleanup；工厂闭包只克隆具名实现并转交。绑定检查的pin请求不持注册表借用，清理固定原所有者及临时浮窗，不删除Buffer最后内容或用户平铺窗口
- buffer.rs：BoundBuffer具名分派keymap/text/edit/update/open/window/surface，所有调用先用同一Authority复核代次和绑定。文档解析与可变Ui借用分开；同一owner再次attach时，旧句柄创建的浮窗仍登记到当前附着的临时窗口集合，不能冻结为旧句柄快照
- terminal.rs：ui.terminal/v1持有Crossterm后端和恢复守卫；尺寸与draw经core调用。绘制只读已准备数据，panic恢复由宿主钩子兜底
- input.rs：物理映射后转交Desktop，不保存另一份焦点/草稿
- bridge.rs：ui.agent_bridge/v1转交业务命令和快照，订阅泵使用受管事件流；逆操作关闭流、等待泵并回收订阅Scope，不调用agent.shutdown
- content.rs / document.rs：每类内置内容是独立core提供者，激活时声明使用的语义组，project返回拥有型语义Document；只构造可见Buffer，同一Buffer一帧只构造一次。Markdown/Tree-sitter/工具展示缓存不保存实际颜色，纯绘制不调用这些服务
- 内置原生内容project仍实际经过core租约调用，可通过请求source对象身份与提供者BindingId共同校验的一次性NativeSlot传回拥有型文档，避免同进程逐帧JSON/颜色字符串往返。原生结果保留与JSON路径相同的字符清理/行数/8MiB限制；临时槽由Drop回收，超时/取消也不能残留。外部提供者始终返回严格JSON，空字符串不能伪造本地结果，不能为插件开放该私有通道
- editor.rs：ui.editor/v1接收文本、光标、历史和按键，返回新数据；Desktop核对窗口/Buffer/revision/光标后提交。历史不可改写，只有明确Enter能提交原文。文件补全经WorkspaceAuthority
- completion.rs：ui.completion/v1根据只读命令目录返回名称/代次；候选引用须属于同一快照，结果不能执行命令。策略退役或250ms观察超时清空候选并保留原输入
- providers.rs：受管监视任务只比较UI提供者身份/代次/状态变化，触发重绘但不修改输入revision；临时Scope、绘制与普通调用不触发循环刷新
- command_registry.rs：ui.commands/v1统一命令描述、回调与快捷键；ui.command_control/v1仅授予内置用户命令组件。公共回调的字符串只作提示，即使内容像业务命令JSON也不能执行
- builtin_commands.rs / workspace.rs：默认命令和四个默认Tab分别装配，初始化不覆盖已存在的用户排列。普通用户操作仍沿用现有快捷键
- authority.rs / window.rs：对象同时绑定代码所有者与内容所有者；普通操作pin_live，清理只允许原所有者使用已安装代码。窗口句柄核对Buffer绑定，不能操纵被重绑定的视图
- snapshot.rs：可检查的布局与内容快照，不传Ratatui Frame、可变引用或终端句柄

## 数据和生命周期

Document使用严格JSON，支持语义组组合的文本、列表和分页；不接受未知字段、非法组名或对齐。旧命名色/add只作为输入适配，任意RGB/Indexed及非零remove明确拒绝，不允许绝对色进入内部语义模型。纯文本更新不超过2MiB/65536行，结构化载荷不超过8MiB

Document.blocks提供text/card/table块，不能与lines/items/pages混用；最多4096块、合计65536源行，卡片padding为0..4。document/blocks.rs先校验协议，render/blocks.rs按窗口内宽产生卡片/表格语义文本；render/wrapped.rs将连续源行适配成保留式Text页，稳定前缀复用真实Tree/Layout。AppBuffer.text()读取不含布局内边距的投影文本。宽字占位格恢复背景，防止卡片出现孔洞

Buffer更新携带预期revision；同一扩展键重新装配时复用Buffer身份。退役只撤销交互/临时浮窗并标记离线，不清空用户草稿、最后内容或平铺视图。Window视口独立，关闭视图不删除Buffer；编辑经共享文本重定位规则同步各窗口光标

内容投影读取不可变请求；返回后核对界面revision、Buffer revision和提供者代次。外部异步操作不持有Ui的RefCell借用，不与业务Actor形成回调等待环。观察超时不等于已接受工作被强行中止

命令名称/描述/参数/快捷键严格校验，目录最多256项。扩展不能覆盖Ctrl+C/D/W、Alt+1..4、Enter/Tab/Esc或F5..9，也不能抢占普通文字；F1..4默认不绑定。模态或窗口前缀期间不派发扩展全局快捷键

ui.desktop是显式的广域界面能力，不应默认授予业务模型。公开注册目录不授予Client、角色管理、终端或组件加载能力；这些须由可信宿主明确装配

## 验证

cargo test -p next_tui覆盖纯框架和core调用。tests/component_desktop.rs实测Lua面板替换保留Buffer/草稿/平铺、回收临时浮窗和拒绝旧句柄；tests/component_commands.rs实测动态候选、仅补全不执行、回调/快捷键撤销、拒绝伪造业务命令及Lua编辑策略。最终终端行为还须运行app五套PTY
