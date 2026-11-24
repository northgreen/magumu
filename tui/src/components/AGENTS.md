# TUI能力组件

生产TUI与agent共享composition_host::Application，在同一LocalSet调用，不创建第二个Runtime。装配使用derive(Component)和install_in；inject字段统一声明/解析ClientBinding，不手写重复依赖列表。工厂只装配、克隆并转交具名实现，注册、清理和实际方法不嵌套在provide/Object::export闭包中

## 固定协议

固定接口统一component_interface及生成Client，结构化业务接口主版本2，直接收发ComponentValue DTO。稳定名义身份显式声明，不能使用Rust路径作为wire身份。接口清单与错误分层见../../PROTOCOLS.md；用户配置的Keymap version仍为1，不与接口major混用

- desktop.rs/input.rs/control.rs：InputAction/InputReply、布局快照、定向命令直接传DTO；events.rs将Crossterm事件映射为具名字段/枚举，不暴露位标记布局
- input_data.rs：保留原生KeyEvent/MouseEvent调用体验，在组件边界转换协议；Editor工作区沿用agent无损PathValue
- bridge.rs：Command/Snapshot/Event直接转交agent客户端；受管订阅先注册清理后发布，关闭UI不关闭agent，清理关闭流、等待泵并回收Scope
- action_registry.rs/action_dispatch.rs：独立ui.actions/v2；Descriptor和Invocation含明确字段，动作实现归提供者，动态args保持无能力数据树并逐调用校验Schema。DispatchTarget捕获Window/Buffer/owner/handler及命令generation；准备、租约后复核、执行、返回校验、提交分开，不能把await后的检查挪到前面。可信本地操作不RPC；扩展后台任务同视图非重入，queued与真实core调用busy分别回收。action_dispatch/file_completion.rs固定原编辑文本、光标及Buffer revision，迟到补全不覆盖新草稿
- command_registry.rs/builtin_commands.rs：ui.commands/v2与受限ui.command_control/v2；公共回调只允许Execution::Notice，不能凭Builtin分支或像命令JSON的文本取得业务权限。/yolo、/approve仍走统一命令→动作→Coordinator写盘确认
- control/inspection.rs：/inspect context在Actor外调用私有检视能力，
  等待时不持Ui借用，返回复核原Window/Buffer/revision/agent。
  排版在计算池，每页最多64KiB/4096换行，只保留选中页；控制符转义，
  不发送生成、压缩、预热请求或提交回收。不要把历史RequestRecord当下一次预览。

全局命令Notice允许装配期间主动切焦点，但仍检查原窗口/Buffer绑定及命令generation；业务结果提交另核对当前焦点与agent。提示不能获得业务操作权限，关闭或重绑原窗口后迟到提示仍拒绝
- keymap.rs/keymap_buffer.rs：独立ui.keymaps/v2返回Config；定义权威在keymap/registry.rs，Desktop只持编译快照与InputState。局部绑定只限获授Buffer命名空间及buffer_view Hydra
- editor.rs/completion.rs：请求/回复直接传DTO；Desktop提交前核对原Window/Buffer/revision/光标。编辑历史不可改写，仅明确Enter可提交原文；候选引用须属于同一目录快照，只补全不执行
- content.rs/content_data.rs：ContentRequest/Read/ReadReply/Document直接传值。分页先skip/take再clone，结果在一次ComponentValue转换中执行8MiB预算。ToolRef独立于用户query，不把详情身份藏在JSON字符串
- document.rs/document/：语义Document、块、行、样式的稳定协议。统一native校验、控制字符清理和预算，不接受终端Widget或Frame。sizing.rs直接计数，不为长度验证创建整文档JSON
- buffer.rs/window.rs/surface.rs：Buffer Document/Config、Window Viewport/FloatPlacement/Split、Surface Batch直接传DTO；update/edit保持真实文本。每个操作先核对Authority和绑定，关闭视图不删除Buffer
- appearance.rs/appearance/source.rs/theme_provider.rs：Declaration、Theme与快照均为DTO。高亮声明只含name/purpose，独立主题决定颜色和链接；受限theme_control不能经普通清单授予。计算池编译后核对expected revision/提供者代次再原子发布
- tool_presenters.rs/tool_presenters/：Registration/Request/Document/ToolSpec直接传值，Request.version=2；mode为Compact/Detail。绑定只describe，不授予execute。RAW完整记录只在最终详情预览格式化。真实ToolPresenter、Request/Mode、Document协议和着色实现唯一位于../../../tool-presenter，TUI重导出同一生成Client；NativeDocument/结构及样式校验仍由宿主扩展trait负责。../../../tool-presenter-module仅提供完整Component工厂薄入口，不依赖TUI
- data_tree.rs/action_data.rs/shape_data.rs：动态参数为严格JSON数据子集，直接递归映射Data/Value，不做文本或Serde DTO中转；固定字段保持名义Record/Variant。Schema显式逐分支映射，禁止能力伪装
- terminal.rs/providers.rs/workspace.rs：方法形状未变化，保留v1；Terminal持有与恢复终端，draw只读准备好的Ui
- registrations.rs保存有界附属注册候选；命令、动作、工具展示和Buffer绑定共享core发布屏障。候选仅可覆盖本批旧owner，候选自己可以验证待发布动作，全局目录在cutover前只见旧注册；失败清理与旧undo均不能删除新注册。提供者监视读取真实发现槽，不把隔离realm中Active实例当成已发布提供者

ui_draft.rs为每个Publication创建一次私有Desktop草稿，Buffer/Surface/Window和局部键位统一经Access路由；提交前的候选更新不通知可见Prepare，旧消费者始终读写原Ui。同owner重复attach复用草稿Buffer与临时浮窗集合。cutover的LocalSet同步参与者复核窗口/焦点/视口/身份分配游标、键位generation及每个获授Buffer的revision/owner，再一次导入几何与选定扩展Buffer，发布后句柄自动转回原Ui。saved_views与completion_views按候选相对基线的逐键差量导入（含删除），保留live无关缓存更新；同键两侧改成不同结果时在任何导入前以TargetChanged拒绝。只在候选初始化复制，不在每次按键复制；导入立即释放复制正文。未授予的业务Buffer、用户配置、持久历史和Snapshot不从候选导入。冲突或初始化失败仅丢弃草稿，旧undo不能删除新画面；文件/网络等外部初始化副作用仍不宣称可回滚

## 权限与生命周期

公开Desktop只授予扩展Buffer创建/操作，不导出全局snapshot、输入或宿主清理控制。Control/command_control是受限门面，公开方法存在不等于获得对象。Desktop/Theme/CommandRegistry多门面仍共享一个owner

对象同时绑定代码owner与内容owner。普通操作pin_live；清理只能使用原所有者已安装代码。Window句柄核对原Buffer绑定，不能操作被重绑定视图。同一owner重新attach复用Buffer并共享当前临时浮窗集合；退役只撤销交互和临时浮窗，保留草稿、最后内容与用户平铺窗口

工具绑定注册必须pin_live_owner、完整指纹、当前提供者和Object.originates_from(Runtime,BindingId)共同验证；外层owner_identity、同样描述或同数值BindingId都不能代替原签发者。动态语言增加业务代次保护时保留origin

ToolExecution.tool_session隔离不同进程generation复用，缺失/不匹配来源的历史只用内置展示；标签不授予权限。展示按原run/call/generation及提供者匹配，不能换名接管历史。preparation按Compact/Detail分别缓存，100ms观察超时或错误负缓存；回退不改变工具终态或原始结果。目录撤销清除展示及历史排版缓存，保留业务记录

Surface后台准备前后复核Authority、Buffer revision与原Tree revision；节点click只能引用原内容owner注册的动作。计算池校验Schema后提交前核对原handler；排队/实际调用固定Window/Buffer/Scene/owner/revision/公开版本。Document或纯文本提交撤销旧直接Surface所有权，迟到结果不得覆盖新内容

## 输入和性能

原生键位匹配与编辑走本地快路径，不逐键查询目录、新建Scope或转换完整Editor。命令目录通过commands_dirty/commands_changed失效；注册通知失败仍返回原undo。内容缓存按业务generation、Buffer/query、提供者epoch；同sequence新Snapshot仍增加generation

完整快照同步及Prepare由独立JoinSet监管，退出取消并回收；等待期间新事件由refresh_ticket保留。CPU解析、长内容校验、Markdown/工具预览、布局与着色在计算池执行，不能用spawn_local冒充卸载CPU负载。异步扩展等待期间不持Ui RefCell借用，Scope始终显式清理

内置内容仍实际经过core租约，以请求source对象身份与提供者BindingId验证一次性NativeSlot，避免反复映射整份文档。槽由Drop回收，取消/超时无残留；只有真实槽交付时Option<Document>::None才合法，外部空结果拒绝。原生与外部结果保持同一字符清理、深度和单批预算；完整历史的范围规则见下段

NativeSlot携带Markdown准备时的content_generation和Preparation ticket；内置提供者在实际读取Ui、构造稳定历史之前复核二者。core租约等待期间的新快照或renderer失效不能把ready的源码回退写入稳定历史。提交端同样拒绝过期批次，不把正常刷新标成提供者离线

工具预览及展示器准备先于Markdown批次捕获；展示器提交会推进content_generation，该代次必须成为随后正文投影的起点。同一Prepare可展示新卡片，不能因本批依赖更新而拒绝全部正文

内置Conversation通过document/history.rs按源行范围使用原生槽：通常每批512KiB/1024行，单个较长行独占批次且不超过8MiB。范围借用已类型化原生行计算精确编码成本，不复制行、不反复执行整文档校验；元数据、结构、深度与单行容量仍校验，字符清理由原块统一执行。宿主保留原始块边界、Arc及连续坐标，不把内部范围变成Document.pages；总历史不再作为单个Document受载荷总量限制。外部Document与其他内置内容的总量预算不变。原生槽携带Result，容量等数据错误不应作为core端点执行错误抛出；故障后同一提供者可恢复

主题单一权威为Appearance：provider或内置主题→用户palette/groups overrides→窗口视觉状态，覆盖assignment整体替换后统一编译/降色。ThemeSettings配置/命令/原生控制共享状态；configure先完整编译再CAS提交。v2只在身份变化/显式reload读取；v3监视任务每100ms轮询轻量revision，按BindingId/revision负缓存，全量快照与编译前后均核对身份/revision。坏候选保留旧主题，Status区分最后有效与最近尝试来源；v3卸载不能静默回落到已存在的默认v2。管理v3与v2同样受限，普通内容无权持有

换主题/降色/焦点只paint，不改变Buffer/Tree revision、不重跑正文、Markdown、Tree-sitter或布局。Document与Surface使用各窗口focused状态，色彩能力不进入几何键。chrome同内容Prepare不得推进Buffer revision。内置flavor由theme_provider/builtin读取固定官方资源，palette26色不得混入应用派生色

每次实际provider快照分配独立source_request令牌，v2/v3都必须在异步边界后复核；不能从共享State取“最新revision”替代本次候选捕获的revision。v2重叠reload与v3迟到旧快照由tests/theme_runtime/race.rs真实挂起/释放调用验证

命令目录最多256项。名称/描述/参数/快捷键严格校验，扩展不能抢占安全入口、普通文字或模态范围；旧异步失败只取消原输入generation，不干预新Hydra

## 文档与验证

Document最多8层、4096块、65536源行，工具嵌套预留宿主一层；表格最多32列/4096行。样式只引用语义组；foreground/background任意非空值均拒绝，不能利用命名色绕过主题。add仅转为text.*语义效果，非零remove拒绝。旧原生颜色适配只转用途组，不发布legacy颜色名组

cargo test -p next_tui验证公开Rust客户端、Lua DTO夹具、未知原生展示器、Authority/来源/退役、共享编辑、候选、独立视口、模态、主题仅paint与阅读锚点。tests/fixtures/protocol.lua只是测试期按公开Shape构造协议值的工具，不进入生产调用链；不得用它放宽生产缺字段或未知分支的拒绝规则。真实app/PTY验收由应用宿主完成

tests/ui_candidate.rs使用真实Lua验证update/edit/Surface/open后失败保旧、提交前不可见、一次成功切换和候选期间用户编辑冲突；app/tests/pty_ui_candidate.py观察真实VT文本与W/B身份并断言零Run。共享target验收前刷新本工作树依赖根源码mtime，app/src/lib.rs与main.rs都要刷新；固定宿主可通过NEXT_AGENTS_PTY_BINARY指向预先复制的映像，避免其他工作树重新链接污染验收
