# 配置基础库

包名composition_config，只依赖通用数据协议、Schema派生及标准校验器。
不依赖host、agent或TUI，不创建Runtime，不读取文件、环境变量或远程引用。

Schema是结构约束与字段说明的唯一来源。Rust从serde类型和文档注释生成；
外置组件提交同样的Definition。注册前检查Schema、文档、默认值与示例，
校验器编译后复用。组件调用使用Data/DTO，不将Schema包装成JSON字符串。

错误只包含原因码、定义身份和JSON Pointer，不调用标准校验错误的Display，
避免把敏感实例值带入日志。描述和示例属于组件发布物，不含当前有效配置。

实际文件来源、信任、路径解释及CLI属于app；限域Reader和受管配置服务属于host。
配置基础层不能公开一个按任意namespace读取全局配置的能力接口。
