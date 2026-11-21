# 应用模块管理

同一Application中的可信装配入口；不暴露给模型工具或普通扩展

- `mod.rs`：管理清单、依赖顺序、替换/退役和原生代码租约；UI模块归Desktop会话，非UI能力归应用根。受管模块失败替换恢复旧工厂并报告原错误，恢复失败同时报告，不隐瞒部分结果
- `service.rs`：ManagerService用component_interface生成固定管理契约与Client，provider_load映射既有provider-load。业务方法结果继续编码JSON Result，不能改成桥接Err；命令回调用原context构造生成Client，不把调用者资源身份换成装配owner
- `loading.rs`：预先校验语法/ABI/契约，依赖使用Interfaces.restricted复用已授予服务槽。原生模块可直接自描述；Lua可返回Object让宿主发布，无需重复配置业务类型绑定
- `languages.rs`：Backend候选描述预验证；清单backend开放字符串，native保留为C ABI引导加载器，其他名称由prepare_language解析。Backend代码generation Scope归应用根，与发现服务分离；替换/卸载入口不重激活现有脚本，旧工厂持续持有代码。install_prerequisites按加载依赖排序Backend及Adapter前置服务，业务core依赖中不得混入语言发现入口
- `adapters.rs`：Adapter候选工厂在撤下旧实现前验证describe/open与既有Provider模型；短Scope限制目录并回收预检效果，预检不能运行模型生成。完整模型target不能覆盖Provider模型来绕过配额/重试。运行时provider-load先登记凭据脱敏，再装配并交由Coordinator发布模型与预算
- `commands.rs`：宿主显式注册component-load/reload/unload/components命令。公共ui.commands只能注册/列举，不能执行宿主命令；只有受限command_control入口可执行
- 命令装配只转交activate；注册与解析共用COMMANDS，ComponentCommands/ManagementCommand通过component_interface生成契约和分派，command_result区分业务提示与协议失败。路径参数保留完整尾部，不做shell拆词；实际调用保留命令调用者context，不能改用装配owner扩大能力。禁止将注册循环、参数解析和manager.invoke重新内联进工厂闭包
- `tests.rs`/`failure_tests.rs`：真实模型和未知面板、命令、失败恢复与无任务重放
- 测试同样要求正常分行、具名中间值和明确的准备/触发/断言/回收阶段；LocalSet闭包不能成为压缩整段测试的容器。保留服务身份、实际调用、无重放和端点归零断言，不为整理格式弱化验证

不得允许清单替换Coordinator、Journal、终端、Desktop或权限权威。跨语言回调保留消费者资源记账，但解析目录限制为代码所有者授予集合；描述发现不等于服务调用能力。合作式目录隔离不是原生恶意代码安全边界

`NativeLibrary::open_versioned`保留不可变临时代码映像直到最后租约释放，防止dlopen复用和同路径编译覆盖；不自行删除仍被Faulted回执使用的代码。UI所有权切换或接口身份变更必须先卸载再加载，不作为同名替换隐式执行
