# 配置基础库

包名composition_config，只依赖通用数据协议、Schema派生及标准校验器。
document.rs 是用户配置唯一 JSONC 文本边界，生成 ParsedDocument 并记录原始
JSON Pointer/UTF-8 字节/Unicode 行列；接受注释与尾随逗号，重复键先于合并拒绝。
严格 JSON 的 HTTP、机器清单、ABI 等入口维持各自现有协议解析。
不依赖host、agent或TUI，既不创建Runtime，也不读取文件、环境变量或远程引用。

Schema是结构约束与字段说明的唯一来源。Rust从serde类型和文档注释生成；
外置组件提交同样的Definition。注册前检查Schema、文档、默认值与示例，
校验器编译后复用。组件调用使用Data/DTO，不将Schema包装成JSON字符串。

示例校验同根复用引用Registry及PatternCache，逐字段保留default/examples拒绝与原始JSON Pointer。CompilationScope仍限同线程同步装配批次，按完整Schema指纹和定义身份复用有效编译结果，最多16项/8MiB源码；最后作用域退出释放强引用。app的来源分层至最终Catalog校验共用批次。

StartupCompilationScope::enter显式圈定跨线程启动批次：来源信任确认后进入，bootstrap完成后drop；并发及嵌套守卫共享最多16项/8MiB源码预算，末个guard退出清空缓存强引用。只按完整Schema指纹（含description/default/examples/类型）跨Definition身份复用纯不可变受检Schema与编译程序，调用错误仍绑定当前Definition id。配置值、授权与实例校验结果均逐次处理；运行时没有全局常驻编译缓存。

错误只包含原因码、定义身份和JSON Pointer，不调用标准校验错误的Display，
避免把敏感实例值带入日志。描述和示例属于组件发布物，不含当前有效配置。

protocol.rs定义便携Reader/Binder/Snapshot，通过component_interface生成唯一契约；
ReaderSource/BindingSource只作二进制内适配，不在ABI传Rust trait。
binding.rs提供ConfigBinding/ConfigRef；绑定时比较类型Schema指纹，读取不重复编译。
外置后续方法必须read_in本次CallContext，不能保存激活请求通道用于未来请求。
ConfigSnapshot同时返回Schema身份、revision和类型化值。

实际文件来源、信任、路径解释及CLI属于app；真实Owner权威和受管配置服务属于host。
配置基础层不能公开一个按任意namespace读取全局配置的能力接口。

merge.rs从冻结Schema推导原子选择值，既不写主题路径特判，也不填默认值。
来源跟踪和合成必须共用此策略，JSON Pointer段中的波浪号和斜杠按标准转义。
