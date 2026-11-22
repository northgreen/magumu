# 应用模块管理

同一Application中的可信装配入口；不暴露给模型工具或普通扩展

管理服务和命令通过derive(Component)/install装配，inject字段生成依赖列表和受检客户端，inputs不当用户JSON格式。loading.rs将清单Definition放入同一PreparedAssembly::native，再生成core Component；保留未知契约/Continue/自发布与受限目录，factory/entry仍是运行时协议，不能强行归为Rust静态字段

- `mod.rs`：管理清单、依赖顺序、替换/退役和原生代码租约；UI模块归Desktop会话，非UI能力归应用根。transaction.rs先在独立realm完整激活候选，再用Runtime::cutover原子切换全部发现；失败保持旧BindingId/epoch/VM状态，不重新激活旧工厂。成功提交后的资源清理交给core，Faulted不伪报回滚
- `service.rs`：ManagerService用component_interface生成app.components/v2与Client，provider_load映射既有provider-load。list无参数，返回Result<Inventory, Error>；其余操作返回Result<String, Error>。业务失败不能改成桥接Err；命令回调用原context构造生成Client，不把调用者资源身份换成装配owner
- `inventory.rs`：ComponentValue列表DTO，modules明确name/interface/不透明id/枚举state/可选epoch/native_instances，retained_code明确name/native_instances。list不编码JSON，commands.rs最后展示时才格式化文本；Removed表示内核快照中已无该身份，不能伪造epoch
- `loading.rs`：预先校验语法/ABI/契约，依赖使用Interfaces.restricted复用已授予服务槽。原生模块可直接自描述；Lua可返回Object让宿主发布，无需重复配置业务类型绑定
- `target.kind=assembly`直接接入host的完整AssemblyDefinition及独立inputs，递归准备所有后代工厂；Manager检查整图导出冲突、加载依赖及所有真实后代就绪。定义中的factory持有源码与后端选项，外层path不读取。JSON inputs仅为纯数据，不能自造Object/Handle；能力须由宿主授予
- `languages.rs`：Backend v2候选Description直接类型化预验证，不解析JSON；清单backend开放字符串，native保留为C ABI引导加载器，其他名称由prepare_language解析。loading.rs仅在用户配置边界把backend_options转为Data。Backend代码generation Scope归应用根，与发现服务分离；替换/卸载入口不重激活现有脚本，旧工厂持续持有代码。install_prerequisites按加载依赖排序Backend及Adapter前置服务，业务core依赖中不得混入语言发现入口
- `adapters.rs`：Adapter候选工厂在撤下旧实现前验证describe/open与既有Provider模型；短Scope限制目录并回收预检效果，预检不能运行模型生成。完整模型target不能覆盖Provider模型来绕过配额/重试。运行时provider-load先登记凭据脱敏，再装配并交由Coordinator发布模型与预算
- `commands.rs`：宿主显式注册component-load/reload/unload/components命令。公共ui.commands只能注册/列举，不能执行宿主命令；只有受限command_control入口可执行。/components将结构化Inventory投影到命令组件持有的只读Buffer浮窗，Ctrl+W c关闭，避免多行清单被两行状态栏裁掉；Manager仍保留实际命令caller，不以展示Buffer的owner扩大管理权限
- 命令装配只转交activate；注册与解析共用COMMANDS，ComponentCommands/ManagementCommand通过component_interface生成契约和分派。ui.command_handler/v2接Invocation，返回Result<Execution, Error>；注册直接传SlashCommand，不编码JSON。路径参数保留完整尾部，不做shell拆词；实际调用保留命令调用者context，不能改用装配owner扩大能力。禁止将注册循环、参数解析和manager.invoke重新内联进工厂闭包
- 管理命令使用ManagerServiceClient和公开CommandDirectoryClient，不手写固定方法invoke；Backend/Adapter预检同样使用生成客户端。loading.rs的清单entry名称/参数集合是运行时协议，仍经通用Object调用，不伪造固定Rust接口来遮掩动态边界
- `tests.rs`/`failure_tests.rs`：真实模型和未知面板、命令、失败恢复与无任务重放
- 测试同样要求正常分行、具名中间值和明确的准备/触发/断言/回收阶段；LocalSet闭包不能成为压缩整段测试的容器。保留服务身份、实际调用、无重放和端点归零断言，不为整理格式弱化验证

普通清单禁止宿主控制面；用户显式执行/component-trust 清单.json或--trust-component 清单.json后，该规范清单路径和name获得full_product批准并持久到用户state/component-trust.json。可信profile不限制产品命名空间，仍校验类型/ABI/输入和生命周期。/component-revoke 名称实时撤销目录、已签发对象、嵌套能力和子委托；不卸载状态，不重新激活旧工厂。批准不隐式加载，后续component-load仍走原管理入口

trust.rs维护持久批准和内存撤销租约，调用的实时检查在compat::CapabilityGrant/Interfaces/Object/Endpoint。可信代码可用ctx:capability('graph')获得主体专属GraphControl；普通Kernel没有该能力。graph授权、目录及跨语言回调始终保留原主体租约，转交到其他caller也不能恢复已撤销能力。跨语言回调保留消费者资源记账，但解析目录限制为代码所有者授予集合；描述发现不等于服务调用能力。合作式目录隔离不是原生恶意代码安全边界

`NativeLibrary::open_versioned`保留不可变临时代码映像直到最后租约释放，防止dlopen复用和同路径编译覆盖；不自行删除仍被Faulted回执使用的代码。UI所有权切换或接口身份变更必须先卸载再加载，不作为同名替换隐式执行
