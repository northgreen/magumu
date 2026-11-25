# 配置基础库

包名composition_config，只依赖通用数据协议、Schema派生及标准校验器。
不依赖host、agent或TUI，不创建Runtime，不读取文件、环境变量或远程引用。

Schema是结构约束与字段说明的唯一来源。Rust从serde类型和文档注释生成；
外置组件提交同样的Definition。注册前检查Schema、文档、默认值与示例，
校验器编译后复用。组件调用使用Data/DTO，不将Schema包装成JSON字符串。

错误只包含原因码、定义身份和JSON Pointer，不调用标准校验错误的Display，
避免把敏感实例值带入日志。描述和示例属于组件发布物，不含当前有效配置。

protocol.rs定义便携Reader/Binder/Snapshot，通过component_interface生成唯一契约；
ReaderSource/BindingSource只作二进制内适配，不在ABI传Rust trait。
binding.rs提供ConfigBinding/ConfigRef；绑定时比较类型Schema指纹，读取不重复编译。
外置后续方法必须read_in本次CallContext，不能保存激活请求通道用于未来请求。
ConfigSnapshot同时返回Schema身份、revision和类型化值。

实际文件来源、信任、路径解释及CLI属于app；真实Owner权威和受管配置服务属于host。
配置基础层不能公开一个按任意namespace读取全局配置的能力接口。

merge.rs从冻结Schema推导原子选择值；不写主题路径特判，不填默认值。
来源跟踪和合成必须共用此策略，JSON Pointer段中的波浪号和斜杠按标准转义。
