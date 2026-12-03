# 新增配置字段

读者：准备给应用或组件增加严格配置字段的人。
前置：[配置指南](../app/CONFIGURATION.md)、[config/README.md](../../config/README.md)、
`app/src/configuration/catalog.rs`。

## 1. 先确定字段属于谁

| 字段类型 | 声明位置 | 挂载方式 |
|---|---|---|
| 角色、调度、上下文预算与权限策略 | `orchestration/src/config/declarations.rs` 的 `AgentSettings` | 定义名 `agent`，字段直接位于根对象 |
| Model/Provider、目录与传输设置 | `model/src/settings/`、`model/src/model_catalog/` | 由应用聚合及外围桥引用领域声明，保持现有根字段 |
| 工具声明与默认规则 | `tools-provider/src/spec.rs`、`permission.rs`、对应工具合同 | 领域类型声明，外围策略消费 |
| TUI 主题、剪贴板、终端、外部编辑器、图片 | `tui/src/configuration/` 等 | 顶层段，例如 `theme`、`clipboard`、`terminal` |
| 知识维护与检索 | `knowledge/src/configuration.rs` | 顶层段 `knowledge` |
| MCP | `mcp-protocol/src/settings.rs` | 顶层段 `mcp` |
| 文档格式与来源 | `document-reader/src/lib.rs` 的 `Settings` | 顶层段 `documents` |
| 网络审计 | `model/src/network_audit/` 的 `Settings`，外围保留应用协议投影 | 顶层段 `network_audit` |
| Skills、Keymap、启动 | 各自 owner | 顶层段或独立配置 |

完整 `Config` 位于 `app/src/configuration/application.rs`，只组合各 owner 的段。
字段、默认值、说明和 Schema 由同一领域类型声明；外围桥保持应用合同投影。

## 2. 声明字段

```rust
/// 单次模型请求允许的最大工具批次。
/// 正整数；省略时使用调度默认值。
#[serde(default = "default_tool_batch")]
#[schemars(range(min = 1))]
pub tool_batch: usize,
```

要求：

- 文档注释就是字段说明，会进入 Schema 和中文参考。
- 默认值由 `#[serde(default)]` 或显式函数处理；`null` 的语义按字段类型声明。
- 约束用 `schemars` 表达：范围、长度、枚举、示例。
- 结构体使用 `#[serde(deny_unknown_fields)]`；根 `version` 和
  `Provider.adapter_version` 继续拒绝。
- 敏感值不要写进示例；凭据字段使用环境引用或命令来源。

## 3. 挂载定义

已有段直接加字段即可。新增独立段时，在
`app/src/configuration/catalog.rs` 的 `build_builtin` 中登记：

```rust
catalog.mount(
    Definition::typed::<my_component::Settings>("my_section")
        .map_err(configuration_error)?,
    Some("my_section"),
)?;
```

- 第一个参数是定义名，第二个参数是根字段前缀。
- `AgentSettings` 使用 `Definition::new("agent", agent_schema())` 且前缀为 `None`，
  字段直接出现在根对象。
- 挂载会校验字段说明、引用、默认值和示例；不合格的定义在启动时失败。

## 4. 读取配置

- app 持有完整 `Config`；外围执行消费 `AgentSettings`，领域服务只读取自己的设置或获授能力。
- 独立组件通过宿主签发的 `ConfigRef<Settings>` 或 `ConfigBinding<Settings>` 读取；
  真实组件 owner 建立后才解析 Binder。
- 修改需要重启的字段在文档里标明；运行期可重载的字段单独说明。
- 文件路径字段相对配置文件解析；不要依赖进程当前目录。

## 5. 示例与文档

1. 更新 `app/config.example.json`，放入最小可用示例。
2. 更新 [doc/app/CONFIGURATION.md](../app/CONFIGURATION.md) 的对应段落。
3. 需要新段时，在配置指南中说明字段归属、默认值和重启要求。
4. 重新导出 Schema 与参考：

```sh
cargo run -p magumu -- config schema --out dist/schema/application.schema.json
cargo run -p magumu -- config schema --component my_section --out dist/schema/my_section.schema.json
cargo run -p magumu -- config docs --out dist/reference
```

`dist/` 被 Git 忽略；发版时由打包脚本重新生成。不要手改生成物。

## 6. 测试

```sh
cargo test -p magumu
cargo test -p magumu_orchestration
cargo test -p magumu_model
cargo test -p composition_config
cargo run -p magumu -- config check --config app/config.example.json
```

覆盖：

- 缺省值、显式 `null`、非法类型和未知字段。
- 重复键、根 `version`、旧字段迁移。
- Schema 导出包含说明、默认值和约束。
- 需要组件绑定时，验证 `ConfigRef` 解析与指纹校验。

## 7. 同步文档与发行

- 新段加入 `app/src/configuration/catalog.rs`。
- 需要随发行包分发示例时，更新 `app/distribution.json` 的 `resources`。
- 字段影响用户操作时，同步 `doc/app/WORKFLOW.md` 或对应指南。
- 改协议字段时走 [EVOLVE_PROTOCOL](EVOLVE_PROTOCOL.md)。

## 8. 清单

- [ ] 字段属于正确的 owner
- [ ] 文档注释、默认值、约束完整
- [ ] 定义已挂载，前缀正确
- [ ] 示例配置与配置指南已更新
- [ ] `config check` 与 Schema 导出通过
- [ ] 解析、默认值、非法输入测试通过
