# 中立模型领域

包名 `magumu_model`，Rust 2024。职责基准：2026-12-03。

## 职责与依赖

- `settings/`、`model_catalog/`：Model/Provider 字段、默认值、Schema、目录与来源声明的唯一所有者。
- `service.rs`、`service/`：宏生成的受管模型工厂、计数、Provider 绑定、尝试准入和 HTTP 能力。
- `transport/`、`edge.rs`：供应商协议编解码与传输边缘。
- `credentials/`、`network_audit/`：有界凭据生命周期及中立网络审计关联。
- 依赖 agent 中立消息和模型合同、core/compat/host/config；禁止引入 orchestration、tools-provider 或 knowledge 实现依赖。

任务、角色、Run、上下文策略与持久费用裁决由外围拥有。
旧 `agent.model_request/v3`、`api.model_client/v6`、Adapter/Observer 和业务错误 wire 的映射归 `orchestration` 桥。

## 接口约束

`Factory` 管理共享连接与 Provider 槽。`Bindings` 显式携带 `Admission` 和可选
`AttachmentReader`；首次与重试请求均经准入能力。`AuditLink` 只含有界标量与
`TaggedId`，调用方负责业务身份转换。附件在 HTTP 边缘编码，读取经受管能力。

凭据在真实发送前获取，成功值跨同来源请求复用并只驻留有界内存。
日志与错误出口使用脱敏分类。连接、响应头、流空闲超时保留明确阶段和错误类型。
用量是绝对快照，未知值与零分开；结束原因、部分正文和 replay 保持无损。

配置校验、离线 describe、计数与工厂构造保持离线。
配置说明从唯一 Schema 导出；字段变更同步 app Catalog、Reader 与配置示例。

## 验证入口

```sh
cargo test -p magumu_model
```

测试使用临时凭据和本地回环 HTTP，覆盖取消、超时、协议终态、重试准入、Provider 槽和审计失败。
构建由主线程按根共享 target 与统一锁协调。

TODO：源码冻结后复核外围桥对 Factory/Admission 的实际消费、Adapter wire 完整投影及重试前后的费用与审计屏障。
