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
- 受管目录和真实 Owner 权威位于 `composition_host::configuration`
- Reader/Binder/Snapshot 的便携协议位于本库 `protocol`，host 重导出相同 API

配置目录只公开 Schema。有效值只能通过宿主签发的单段 Reader 获取，
不能从公共目录按任意名称读取。注册者或接收者退役后，普通旧调用失效；
原消费者的真实core清理上下文仍可读取冻结的旧值，不能转向新实例。

## 组件绑定

可信宿主持有 `ConfigurationControlClient`，先用 `register` 登记定义与值，
再用 `binder(definition)` 签发固定一段配置的 `ServiceRef<ConfigurationBinder>`。
`register` 的回执属于真实注册者；注册作用域应覆盖声明的有效期。
Binder 不保存临时安装作用域，只有 `activate()` 才绑定真实调用者。
它没有 namespace 参数，不能改选其他配置段。

本地组件显式声明字段，生成的 `ServiceInputs.settings` 类型为
`ConfigBinding<Settings>`，宿主以 `ConfigBinding::new(binder.object)?` 传入：

```rust,ignore
#[derive(Component)]
struct Service {
    #[config]
    settings: ConfigRef<Settings>,
}
```

配置类型通过 `Deserialize + JsonSchema` 描述；不增加字段说明 DSL。
真实组件 Owner 建立后，宏才机械解析 Binder 并具名初始化字段。
解析时比较完整 Schema 指纹并检查 serde 解码；后续读取不会重新生成 Schema。
`ConfigSnapshot<T>` 将 `definition/fingerprint/revision/value` 一起返回。
默认值由实际 serde 默认处理，显式 null 按类型自身语义解码。

便携组件将 Binder 声明为明确的依赖槽，不生成能力类型的纯数据 input：

```rust,ignore
#[derive(Component)]
#[component(portable, input_name = "demo.service.inputs")]
struct Service {
    #[config(identity = binder_identity(&inputs.instance))]
    settings: ConfigRef<Settings>,
    #[input]
    instance: String,
}

#[component_interface(namespace = "demo", name = "service", version = 1, portable)]
impl Service {
    pub async fn label(&self, context: CallContext) -> Result<String> {
        Ok(self.settings.read_in(context).await?.value.label)
    }
}
```

`identity` 在 prepare 只求值一次，`requires` 固定完整 Binder 契约。
宿主用 `export_binder_slot` 将已有单段 Binder 放到该明确槽位，
通过 `Application::provide` 或真实组件导出安装；两实例使用不同槽和 Binder。
没有改动 PortableAssembly/Module 的纯数据输入校验。
工厂激活的 capabilities 仍走既有 `requires` / `Instantiate.services` 授予链。
Lua 用获授的 `binder:activate()` 和 `reader:read()` 调用相同结构化协议。

跨 ABI 后续请求必须用 `read_in(本次CallContext)`，激活请求的通道不能复用。
本地 `read()` 可复用本地业务激活上下文；更换调用通道不更换已绑定的消费代次。
不依赖宏的工厂可手动建立 `ConfigurationBinderClient::new_at`，然后调用
`ConfigRef::<T>::activate(client, context)`；能力必须来自显式授予槽。

值采用注册初值的不可变快照，不假装支持全局文件热重载。
host和app将候选目录与业务发现放入同一个core发布批次，初始化期间不公开候选。
原注册者退役后，旧 Binder/Reader 不会转向同名新注册。
ABI回归覆盖同源Rust组件及双实例槽；app回归通过独立Lua语言cdylib，
实际验证settings读取、失败保留、成功替换与端点回收。

分层合成使用冻结Schema的MergePolicy。普通对象逐键合成，选择分支、数组、
标量和显式null整体替换；策略不填默认值，也不代替最终校验。
