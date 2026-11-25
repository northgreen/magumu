# 组件配置基础

`composition_config` 用 JSON Schema 同时表达配置约束和字段文档。
Rust 通过 `schemars::JsonSchema` 从类型、serde 属性及文档注释生成；
外置语言可以提交同样的结构化 `Definition`。

注册前检查字段说明、本地引用、Schema、默认值和示例；标准校验器编译后共享复用。
错误只返回定义名、JSON Pointer 和约束位置，不打印无效配置的原始值。

```sh
cargo test -p composition_config
cargo run -p composition_config --example schema
```

实际 JSONLS 互操作步骤见 [editor-tests/README.md](editor-tests/README.md)。
JSONLS 只用于开发验收，不是应用运行依赖。

## 行为边界

- 首版使用明确的 Draft-07 Schema，禁止未打包的远程或文件引用
- Schema 中的 `default` 是文档注解，实际默认行为由配置类型处理
- 显式 `null` 不会被通用默认处理替换
- Schema 导出不读取环境变量、用户配置或凭据，不激活业务组件
- 文件发现、信任、来源优先级属于 app
- 受管目录与限域 Reader 位于 `composition_host::configuration`

配置目录只公开 Schema。有效值只能通过宿主签发的单段 Reader 获取，
不能从公共目录按任意名称读取。注册者或接收者退役后，旧 Reader 失效。
