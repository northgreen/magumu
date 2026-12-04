# 演进协议与契约

读者：准备修改 wire DTO、组件接口、原生 ABI 或 TUI 协议的人。
前置：[Agent 协议](../agent/PROTOCOL.md)、[组件指南](../compat/COMPONENTS.md)、
[原生 wire](../compat-native/WIRE.md)、[TUI 协议](../tui/PROTOCOLS.md)。

## 1. 先判断改的是哪一层

| 层 | 位置 | 版本载体 |
|---|---|---|
| 应用业务 wire DTO | `orchestration/src/protocol/` | `wire_struct!` 的 `version`、`agent.*/vN` 名称 |
| 最小内核合同 | `agent/src/interfaces.rs`、`content.rs`、`execution.rs`、`facts.rs`、`model.rs` | `agent.kernel.*` 身份与接口指纹 |
| 组件接口 | `#[component_interface]` | `version` 与契约指纹 |
| 原生 ABI | `compat-native/` | MessagePack ABI 版本、模块接口 major |
| TUI 协议 | `tui/src/components/`、`doc/tui/PROTOCOLS.md` | `ui.*/vN` |
| 配置 Schema | 各 owner 的 `Settings` | 无版本 JSONC + Schema 指纹 |

只改业务内部类型、日志字段或测试夹具时，不需要升协议版本。
改变跨组件传输的字段、形状、身份或语义时才需要。

## 2. Agent wire DTO

应用业务声明位于 `orchestration/src/protocol/records.rs`、`variants.rs` 和 `fields.rs`。
源码包为 `magumu_orchestration`；现有 `agent.*` 与 `api.*` 身份保持原合同：

```rust
wire_struct!(catalog_metadata, Metadata, "agent.catalog_metadata", version = 2, {
    // 字段: 业务类型
});
```

宏生成三层：

1. 私有模块里的具名 `Dto`，派生严格 `ComponentValue`。
2. 业务类型的 `ComponentValue` 委托，逐字段调用 `ProtocolField`。
3. `identity_field`，让业务类型可以嵌套。

规则：

- 业务类型保留自己的 serde 和磁盘 JSON；wire DTO 只定义跨语言 Shape。
- 字段映射集中在 `ProtocolField`；不要用 serde 重命名或默认字段改变名义协议。
- 增删字段、改字段类型、改身份或改语义都提升主版本。
- 旧字段保留兼容时，仍要评估解码路径和默认值；缺失字段不能静默补业务默认值。
- 组件接口名与版本同步写入对应所有者的 `AGENTS.md` 和
  `doc/agent/PROTOCOL.md` 的接口表。

测试：

```sh
cargo test -p magumu_orchestration --test typed_protocol
cargo test -p magumu_orchestration --test page_wire
cargo test -p magumu_orchestration --test model_metadata_protocol
cargo test -p magumu_orchestration --test snapshot_reader
cargo test -p magumu_orchestration --test evolution
```

这些测试核对 `agent.command/v9`、`agent.snapshot/v6` 等类型名、字段 Shape、
错误身份、分支和字段转换。

## 3. 组件接口契约

```rust
#[component_interface(namespace = "demo", name = "greeter", version = 1)]
impl Greeter {
    async fn greet(&self, name: String) -> Result<String> { /* ... */ }
}
```

- 接口身份由 namespace、name、非零主版本组成；方法签名和类型表进入契约。
- 契约有规范化 JSON 的 SHA-256 指纹；同名不同指纹直接报错。
- 方法、参数、返回值或类型表变化时提升主版本；旧客户端不会自动降级。
- 跨语言客户端由宏生成，宿主与模块必须使用同一份契约。
- Portable 值需要 `PortableValue` 证明；普通 JSON 只作为 Data。

测试：

```sh
cargo test -p composition_compat
cargo test -p composition_compat --test interface_identity
cargo test -p composition_compat --test contract_paths
cargo test -p composition_native --test dual_contract
```

## 4. 原生 ABI

- 当前稳定消息格式为 MessagePack ABI v2，布局与限制见
  [doc/compat-native/WIRE.md](../compat-native/WIRE.md)。
- ABI 版本变化需要重新构建所有模块，并更新 `app/distribution.json` 中
  `modules[].interface.major`。
- 模块清单的接口身份、导出符号、代码租约和关闭顺序一起校验。
- 旧模块与新宿主主版本不匹配时明确拒绝。同名库后备不会启用。
- 多实例、异步回调和取消顺序的修改要补 `compat-native/tests/dynamic.rs` 类回归。

## 5. TUI 协议

- 命令、Action、补全、Buffer、Desktop 等接口在 `doc/tui/PROTOCOLS.md` 登记。
- 新增字段或方法时提升对应 `ui.*` 主版本，并同步生成客户端。
- 扩展注册、代次、退役和关闭排空按 [ADD_TUI_SURFACE](ADD_TUI_SURFACE.md) 的约束处理。
- 涉及界面行为时补 `tui/tests/` 与对应 PTY。

## 6. 兼容性规则

- 主版本不一致时明确失败。宿主不猜测旧字段或静默回退。
- 动态模块与宿主一起发布；运行中替换模块受代码租约和候选验证约束。
- Journal 保存业务 JSON，协议 DTO 变化不改写既有 Journal；恢复时按当前业务类型解码。
- 发布清单、模块清单和文档中的版本号保持一致。
- 旧版本保留在 `doc/` 的历史说明中时，标明适用版本；当前实现以源码宏和协议表为准。

## 7. 变更清单

- [ ] 确认改动涉及跨组件传输、接口身份或 ABI
- [ ] wire DTO 版本、接口主版本或 ABI 版本已提升
- [ ] `ProtocolField` 映射与身份字段完整
- [ ] 协议表、AGENTS 版本表和 TUI 协议文档已同步
- [ ] 宿主、模块、客户端一起重建
- [ ] `app/distribution.json` 的接口 major 已更新
- [ ] 协议、兼容、快照与 PTY 测试通过
