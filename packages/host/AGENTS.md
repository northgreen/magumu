# 应用组件宿主

`Application::provide_on`由可信装配者显式选择本应用的WorkerDomain。
可发送工厂在目标域内创建真实对象，依赖解析、发现、代次及回收继续走原core树。
异应用执行域在调用工厂前拒绝；工厂捕获的本地Rc状态须改为目标域内构造。

包名composition_host；Application在后台Tokio LocalSet中创建，持有唯一core
Runtime、后台LocalExecutor、受管WorkerPool、ComputePool及统一Interfaces。
交互宿主使用new_interactive，在magumu-core独立控制线程建立Runtime，
ui_domain单独持有magumu-ui线程。UI域使用相同身份和目录的本地Application视图，
配置及计算预算共享；根管理权继续留在后台拥有者。专用域排除普通workers目录。
UI线程安装PublicationDomain，原子视图发布在同一同步段完成；全部域排空及
线程join后才释放最终代码租约。
完整Application关闭沿根树的实际回执等待排空；单次Scope退役保留五秒观察限制。
ExecutionHandle为工作域签发LocalHost，所有域共享原应用身份与生命周期。
线程内构造本地对象，关闭确认覆盖各域排空、线程join及最终代码租约释放。
`ComputePool`固定应用创建时的Tokio执行器，跨域提交共享同一阻塞池和预算。
计算超限记录`compute_payload_rejected`及实际申报字节和额度；debug事件
记录等待、受理、真实结束以及在途申报峰值，申报量与分配器用量分别测量。
关闭先排空纯计算，再join工作线程，最终代码保活覆盖计算与线程TLS析构。

- lib.rs：Application组合根、Service注册、Scope调用上下文及明确的异步退役/关闭
  `started_at()`读取应用实例创建时的固定时钟；克隆及子系统复用同一值，
  应用内重新装配保持原启动时间，新应用实例重新采集
- configuration.rs：公开Schema目录、受限登记和单段Binder签发。Schema编译在
  计算池完成后复核注册者代次；undo只移除同一注册revision。
  configuration/binding.rs在受管调用中取得实际消费者，不把临时安装Scope当消费代次；
  Reader保留真实注册者和接收者，退役后不能从新Scope复活旧能力。
  configuration/slot.rs把已授予Binder导出为明确的portable依赖槽，转发保留真实caller。
  通用协议在composition_config::protocol，通过便携宏生成唯一契约；host重导出。
  目录不返回有效配置值；这里只支持注册初值快照，不声称支持候选原子热发布
- assembly.rs：ComponentAssembly/PreparedAssembly/InstalledComponent；Component派生的
  inject字段生成同一Dependency描述及resolve，input只接收可信宿主参数。
  install/install_in复用core挂载；多接口检查返回集合，初始化部分失败保留原回执清理。
  install_prepared_in在根Active交接后继续保留ScopeLease，覆盖后代等待和显式错误清理；
  交付句柄或清理完成才解除，Drop仅request_dispose，Faulted仍保留真实树和回执
  动态清单用PreparedAssembly::native保留Continue/自发布和受限Interfaces，不另建容器
- shared_assembly.rs：PortableAssembly到同一ComponentAssembly的适配；
  工厂闭包只克隆并转交activate_local/activate_remote，具名实现按原顺序
  解析依赖、调用工厂并绑定业务owner，初始化回执仍由真实调用方记账。
  prepare_component_module冻结完整工厂和子工厂，激活只按requires授予能力。
  effects保留初始化结果和undo，with_children挂真实core子树并等待整树Active。
  外置业务输出用language::bind_value保护业务代次并保留origin，
  工厂代码owner必须独立于短准备Scope；不增设服务目录或模块Runtime
  prepare_component_module_checked先核对清单与工厂的完整冻结树，包含后代输入
  和工厂选择；PreparedAssembly.register_contracts在复制受限目录前核对并登记
  整树契约，wait_ready等待真实所有权子树，不以根Active替代后代就绪
  PreparedAssembly.retain让代码Scope随真实工厂及整树清理存活；Manager替换记录
  不能提前关闭旧代码Scope。Faulted工厂仍保留该资源，不强行清空
- portable_assembly.rs：prepare_assembly校验并冻结全子图的编译工厂及inputs；
  PreparedGraph.assembly复用PreparedAssembly挂载，真实core父子所有权和逐阶段Continue，
  最终Object集合与提供声明精确一致。install_in等待整棵子图Active并回收失败的新子图，
  取消观察提交dispose；不能用全局settle等代码租约释放。
  各节点只解析自己的requires/provides；子图不在激活时重新发现Backend
- graph.rs与graph/interface.rs：宿主显式approve_graph_control后才签发管理Object；
  普通Kernel不附带此能力。
  inspect/define/prepare/difference/mount/replace/retire及可撤销委托管理受管实例。
  replace在隔离realm激活，通过core批次切换发现；异步边界后复核授权和revision，
  GraphReply保留Revoked/RevisionConflict类型。app另行负责持久full_product批准，
  不把宿主签发入口暴露给普通Kernel
- PreparedGraph.register_contracts在复制guarded目录前向Application唯一目录登记整树契约；
  prepare仍不修改应用目录。ownership.rs按真实子树计算替换覆盖：
  完整替换回收受管根及无导出中间节点，兄弟服务的部分替换保留祖先，
  最后一个剩余服务切走后回收旧根。替换服务祖先若遗漏存活子服务则在cutover前显式
  InvalidOperation拒绝，不能让core的祖先退役误删子服务。
  tests/graph_ownership.rs直接验证外部调用、异步undo、部分替换及多轮fiber/endpoint稳定
- authority/transition.rs：迁移未知服务时从旧provider的真实导出反查authority协议，
  候选省略sidecar也必须拒绝。new_typed声明领域snapshot结构，导出、validate和import统一校验；
  宿主同时校验主体、revision、服务及continuity的原始签发者和完整契约。
  正常迁移/发现提交失败须等待所有已冻结权威abort后返回，Drop仅兜底调用者取消；
  不能一项恢复失败就跳过其余项
  retain_inputs将已导入状态的调用Scope绑定到真实候选工厂，覆盖保存的委托能力
  及旧树异步清理；Manager和Graph都须在生成core组件前接入，不能随迁移观察结束释放
- authority/recovery.rs：Application登记稳定状态的弱引用；撤权后在隔离realm装配可信原生门面，
  通过完整发现批次替换旧入口，再回收旧门面。不能提前retire旧绑定后用expected=None发布，
  core仍保留旧预约的完整导出校验。恢复不重建Coordinator/Desktop引擎，不重放Run
- product.rs：显式批准的ProductControl按发现revision枚举真实服务，open为调用者创建受管Scope并返回继承撤权链的实际Object；目录描述不等于调用权限，已open的嵌套对象同样实时撤权
- packages/app/tests/openness.rs通过真实外部Lua与晚编译native验证产品契约和未知状态；
  openness_concurrency.rs在隔离SQLite上运行双进程维护、取消与四主体检索。
  端点归零须同时观察关闭前core树为空；仅executor.close返回成功不算scope/代码owner已清空
- language.rs：prepare_language短暂解析Backend发现入口，Compiled固定原工厂；
  retain让代码generation Scope随派生工厂存活，discovery仅绑定可退役的入口。
  scope_root用于可信长寿命代码代次，不继承临时加载动作。
  实例最先登记Object.pin_owner租约，最后释放，根关闭时必须先完成VM清理再允许语言代次退役
- 语言固定describe/prepare/instantiate通过compat::language生成Client调用；retain/discovery仍按传入对象契约转发事先未知的方法，不把任意业务对象降级成固定语言接口，也不复制契约或改变签发来源
- 语言Backend/工厂契约均为v2；prepare_language直接接收Prepare并消费Description，Compiled保留结构化请求及原工厂代次，instantiate传Instantiate记录，不序列化JSON
- Compiled.endpoint_with_inputs把实例输入与编译参数分开；endpoint旧入口显式传Null。跨ABI工厂须重编译以接受Instantiate.inputs，不提供旧开发协议兼容层
- tests/lifecycle.rs：并发幂等启动、共享根、调用回执释放及旧调用者拒绝

provide注册的是真正提供Object的core组件，scope声明实际依赖，调用走GuestContext.require_object与Object.invoke，不能返回裸实现或绕过core的effect链。root/context的可复制代理仅转发受管调用，不单独持有业务状态副本

start用异步锁防止并发创建多个根。等待单个组件就绪/移除时不调用全局settle，否则其他长请求会阻塞局部注册。状态快照与Remove之间不具原子性：退役要等待回执清空并重试NotRemovable/并发UnknownFiber，不能把Inactive等同于可立即删除

wait_active、retire与完整装配wait_graph先订阅core局部生命周期通知，再读取权威快照；等待时不使用status/yield_now忙轮询。原五秒观察期限、Faulted/Closed/RuntimeClosed错误和NotRemovable竞争重试保持，通知只合并唤醒，不替代状态与所有权检查

正常关闭先退役并移除所有顶层组件树，再关闭Runtime，最后关闭Executor；Runtime.shutdown后命令通道已关闭，不能再remove_tree。组件工厂可捕获Application，必须在关闭通道前移除工厂，避免Rc循环把整个应用留下。Faulted时不得强行清空以伪造成功

Service和Scope不在Drop中执行异步清理。Scope最后一个句柄丢弃时只提交core的request_dispose，驱动器排空并自动移除所有权子树，Faulted仍保留；显式close提供等待清理完成的确认。Service撤销同样提交自动退役请求，try_reap不阻塞无关长调用

scope会继承compat::active_context中的真实调用者作为父作用域，但必须验证属于同一Runtime；跨服务派生的短作用域不能挂到代码提供者或另一应用下。provide/mount仍显式装配到应用根，避免共享服务随某个Run一起退役

provide_with声明服务依赖；provide_in和scope_in显式绑定父作用域并继承其View，
供UI等独立所有权子树使用。provide_bundle_in让同一状态权威发布多个契约，
并验证返回集合完全一致，不能为公开/受限门面复制状态权威。
provider只读取当前可发现的提供者身份，不返回服务值或提供调用权限

业务组件优先derive(Component)和install/install_in，
不再同时手写依赖字符串与require_object。prepare固化动态身份，
激活只克隆绑定、解析原身份并创建对象；初始化/导出是显式具名函数。
ClientBinding只生成契约/构造受检客户端，
Dependency不会解析未声明服务或借装配时机扩大权限。
既有provide接口保留为通用底层，不能让业务并存两份装配实现

tests/assembly.rs、assembly_bundle.rs覆盖依赖重绑定、动态身份只求值一次、初始化失败回收、重复依赖去重、缺失依赖错误、多接口单owner和跨Runtime父域拒绝；最终须连同所有动态模块和PTY运行，不能只验宏展开

Application.cancellation提供根关闭信号，Run使用其子token；shutdown先触发协作取消，再退役树。core自动回收已移除子组件对应的父级退役回执，短作用域不会在长寿命应用根累积无效回执

request_shutdown只发出根停止意图，不能替代shutdown。UI接收到明确的应用退出操作时先恢复终端，再请求根停止并排空提交；应用所有者最终shutdown通过Coordinator的逆操作绑定清理上下文并完成Journal检查点，不能在根已取消后先等待普通Stop而形成等待环

公开文档使用`RUSTDOCFLAGS='-D missing_docs -D rustdoc::broken_intra_doc_links'`
及`cargo doc -p composition_host --no-deps`验证；重点说明Scope与代码owner的区别，
以及GraphReply内外层错误、候选取消和状态连续性的显式协议
# 可选依赖装配

派生组件的 #[inject] Option<Client> 在每次激活冻结 Some/None。
变更只重激活实际消费者，原 Scope、逆操作和在途调用先排空。
scope_in_with_requirements 接收完整 Requirement<String> 声明；
原 scope_in 将字符串转换为 Required，复用同一内部构造。
注册契约、去重和整树比较均保留 presence，可选缺席仍为 Active。
回归入口为 assembly_optional 与 assembly_optional_portable。
