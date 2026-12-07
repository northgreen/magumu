# 中立模型领域

包名 `magumu_model`，Rust 2024。

## 职责与依赖

- `settings/`、`model_catalog/`：Model/Provider 字段、默认值、Schema、目录与来源声明的唯一所有者。
- `service.rs`、`service/`：宏生成的受管模型工厂、计数、Provider 绑定、尝试准入和 HTTP 能力。
- `transport/`、`edge.rs`：供应商协议编解码与传输边缘。
- `calculation.rs`、`calculation/calibration.rs`：同步纯计算入口与校准算法；快照、文本计数和权重计算复用本领域实现。
- `credentials/`、`network_audit/`：有界凭据生命周期及中立网络审计关联。
- 依赖 agent 中立消息和模型合同、core/compat/host/config；禁止引入 run-controller、tools-provider 或 knowledge 实现依赖。

会话 DTO、模型请求视图及公开错误 wire 归 `session-api`；上下文算法归 `context`，
任务规则归 `tasks`，协作规则归 `collaboration`。Run 身份、实时准入与持久费用裁决
归 `run-controller`。`agent.model_request/v3`、`api.model_client/v6` 和
Adapter/Observer 保持原协议身份，受管工厂接线位于 `run-controller/src/model_bridge/`。

## 接口约束

`Factory` 管理共享连接与 Provider 槽。`Bindings` 显式携带 `Admission` 和可选
`AttachmentReader`；首次与重试请求均经准入能力。`AuditLink` 只含有界标量与
`TaggedId`，调用方负责业务身份转换。附件在 HTTP 边缘编码，读取经受管能力。

凭据在真实发送前获取，成功值跨同来源请求复用并只驻留有界内存。
日志与错误出口使用脱敏分类。连接、响应头、流空闲超时保留明确阶段和错误类型。
用量是绝对快照，未知值与零分开；结束原因、部分正文和 replay 保持无损。

`calculation::input/weights/text_tokens` 在同步路径完成计算；`Snapshot`、`Calibration`、`Sample`
由本领域唯一提供。校准使用实际输入用量，状态随模型服务代次释放。
外围 `model_bridge/token_estimate` 只转换旧 DTO，`components/model_calibration` 只适配
Usage 和终态事件；禁止复制算法或快照结构。

配置校验、离线 describe、计数与工厂构造保持离线。
配置说明从唯一 Schema 导出；字段变更同步 app Catalog、Reader 与配置示例。

重试 Policy 的 max_attempts 使用 Option<u64>：省略为 1，null 无限。
Rule 使用 Option<Option<u64>>：省略继承、null 无限、正整数覆盖；
Rule Schema 保留省略语义。生成及发现共用 CompiledPolicy 首条命中规则。
策略计数使用 u64，Admission/Audit 的 u32 序号饱和；每次实际尝试均须准入，
首事件与认证失败结束重试，退避受上限和取消约束。

## 工作域与共享状态

模型真实 Factory 及连接对象在选定 worker 内构造和复用；跨域传递受管
ServiceRef 和拥有型 DTO，而非 Rc 或裸连接。外围
`run-controller/src/model_bridge/factory.rs` 按实际 caller、Provider 名称和
endpoint 选择固定域；同一 Provider 在每个被使用的域内复用 Factory。
FactoryPool 的构造与去重归外围桥，领域保持中立接口。

Provider 全局 quota 和重试裁决仍归外围 ProviderFactory；凭据缓存与校准
状态保持共享语义，增加 worker 数量保留原配额。域内 Factory
复用同一 CalibrationStore，校准继续以实际输入 usage 为依据。

`run-controller/src/model_bridge/factory_cache.rs` 将每个内置 Adapter 的连接
身份缓存限制为 256 项、16MiB。字节预算覆盖连接 key 的拥有型容量与条目
元数据；HTTP 池和活动代理另由原执行域生命周期管理。已有 key 合并创建
等待者，逐出只释放缓存引用，活动代理继续持有原工厂。pending 条目保留，
容量耗尽且缺少可逐出项时返回 `composition_compat::Error::Busy`。
这里的缓存预算与 worker admission 及 Provider 请求配额分别核算。

回调、审计和附件读取继续经 core 受管能力返回原所有者；Factory 创建位置
只改变执行域，权限与错误 wire 按既有接口转换。关闭时须先清理服务树和
回执，再退出 worker，代码 guard 覆盖计算排空及线程 TLS 析构。

## 验证入口

```sh
cargo test -p magumu_model
cargo test -p magumu_run_controller --lib model_bridge::dto_tests
cargo test -p magumu_run_controller --lib components::model::calibration
```

领域测试入口覆盖计算与校准；外围 DTO 和 Usage 适配分别核验快照一致性与事件转换。
`managed_provider`、`audit_retry`、`http_guards`、`retry_rules`、`cancellation` 集成测试
使用临时凭据和本地回环 HTTP，核验受管调用、准入、审计、重试与取消。
验证须以实际执行结果为准；构建由主线程按根共享 target 与统一锁协调。
