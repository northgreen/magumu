# 中立模型领域

包名 `magumu_model`，Rust 2024。

## 职责与依赖

- `settings/`、`model_catalog/`：Model/Provider 字段、默认值、Schema、目录与来源声明的唯一所有者。
- `service.rs`、`service/`：宏生成的受管模型工厂、计数、Provider 绑定、尝试准入和 HTTP 能力。
- `transport/`、`edge.rs`：供应商协议编解码与传输边缘。
- `calculation.rs`、`calculation/calibration.rs`：同步纯计算入口与校准算法；快照、文本计数和权重计算复用本领域实现。
- `credentials/`、`network_audit/`：有界凭据生命周期及中立网络审计关联。

网络记录的磁盘恢复统一经过 `network_audit/stored_record.rs`，支持旧枚举主体
并保留原件。恢复或请求开始记录失败须提供固定分类诊断，便于发现
`best_effort` 下请求继续、记录缺失的状态。完整宿主与原生模块落盘回归见
`packages/app/tests/network_audit_runtime.py`。
- 依赖 agent 中立消息和模型合同、core/compat/host/config；禁止引入 run-controller、tools-provider 或 knowledge 实现依赖。

会话 DTO、模型请求视图及公开错误 wire 归 `session-api`；上下文算法归 `context`，
任务规则归 `tasks`，协作规则归 `collaboration`。Run 身份、实时准入与持久费用裁决
归 `run-controller`。`agent.model_request/v3`、`api.model_client/v6` 和
Adapter/Observer 保持原协议身份，受管工厂接线位于 `packages/run-controller/src/model_bridge/`。

## 接口约束

`Factory` 管理共享连接与 Provider 槽。`Bindings` 显式携带 `Admission` 和可选
`AttachmentReader`；首次与重试请求均经准入能力。`AuditLink` 只含有界标量与
`TaggedId`，调用方负责业务身份转换。附件在 HTTP 边缘编码，读取经受管能力。

凭据在真实发送前获取，成功值跨同来源请求复用并只驻留有界内存。
日志与错误出口使用脱敏分类。连接、响应头、流空闲超时保留明确阶段和错误类型。
用量是绝对快照，未知值与零分开；结束原因、部分正文和 replay 保持无损。

显式启用正文采集后，SSE失败或完整投影失败时保留有界完整帧前缀快照。
`response_buffer`拥有分片排除与快照预算，存储继续使用统一正文脱敏、配额和
保留期；快照含事件`type`及完成/截断标记，分片增量统一排除，原请求结果保留。

`calculation::input/weights/text_tokens` 在同步路径完成计算；`Snapshot`、`Calibration`、`Sample`
由本领域唯一提供。校准使用实际输入用量，状态随模型服务代次释放。
外围 `model_bridge/token_estimate` 只转换旧 DTO，`components/model_calibration` 只适配
Usage 和终态事件；禁止复制算法或快照结构。

配置校验、离线 describe、计数与工厂构造保持离线。
配置说明从唯一 Schema 导出；字段变更同步 app Catalog、Reader 与配置示例。

## Prompt Cache

`prompt_cache.rs` 及其 `responses` 子模块拥有缓存能力枚举、配置校验、请求标记与
用量解析；`settings/descriptor.rs` 从同一类型导出 Adapter 选项 Schema。
Provider 的 `options.prompt_cache` 默认 `retention: auto`、`capability: none`，
TTL 由供应商选择。网关能力按声明启用，模型名称保持为模型身份。
旧 `retention_24h` 与新 Responses `30m / 12h` 分别校验。
Responses 支持 `implicit / none` 与 `explicit / stable_prefix` 两组配对；
显式断点落在请求开头连续 system/developer 消息的最后一个非空 `input_text` 块。
配对错误或缺少可用初始前缀返回 `Configuration`。TTL 可省略，`policy` 只供本地选择。
Responses 选项要求 `capability: responses`，并与 `anthropic_control`、旧长期保留互斥。
`anthropic_control` 保留兼容端点断点，单独启用无需 capability；`long` 仍需旧长期能力
声明，启用该开关后使用 `ephemeral/1h` 并省略旧 `24h` 字段。

Chat Completions 与 Responses 共用 `AuditLink` 的 project/session/agent 稳定域，
忽略 run 与传输重试序号，再结合 Provider 和远端模型生成缓存键。
缓存命中以服务端用量为准；未知读取或写入保留 `None`，显示为 `—`。
底栏名称保持“缓存”。用户配置与解释统一维护于 `doc/dev/app/PROVIDERS.org` 的
Prompt Cache 节，各领域文档只记录本领域职责。

重试 Policy 的 max_attempts 使用 Option<u64>：省略为 1，null 无限。
Rule 使用 Option<Option<u64>>：省略继承、null 无限、正整数覆盖；
Rule Schema 保留省略语义。生成及发现共用 CompiledPolicy 首条命中规则。
策略计数使用 u64，Admission/Audit 的 u32 序号饱和；每次实际尝试均须准入，
首事件与认证失败结束重试，退避受上限和取消约束。

## 工作域与共享状态

模型真实 Factory 及连接对象在选定 worker 内构造和复用；跨域只传递受管
ServiceRef 和拥有型 DTO。外围
`packages/run-controller/src/model_bridge/factory.rs` 按实际 caller、Provider 名称和
endpoint 选择固定域；同一 Provider 在每个被使用的域内复用 Factory。
FactoryPool 的构造与去重归外围桥，领域保持中立接口。

Provider 全局 quota 和重试裁决仍归外围 ProviderFactory；凭据缓存与校准
状态保持共享语义，增加 worker 数量保留原配额。域内 Factory
复用同一 CalibrationStore，校准继续以实际输入 usage 为依据。

`packages/run-controller/src/model_bridge/factory_cache.rs` 将每个内置 Adapter 的连接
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

明确超限响应的实际计数由 `input_feedback` 解析，绑定发送快照后立即校准；
已知输入上限归当前模型连接的内存状态。Provider 将该类错误交回调用方调整
输入，摘要恢复使用校准查询及原始 `ModelHttp` 详情。
`managed_provider`、`audit_retry`、`http_guards`、`retry_rules`、`cancellation` 集成测试
使用临时凭据和本地回环 HTTP，核验受管调用、准入、审计、重试与取消。
验证须以实际执行结果为准；构建由主线程按根共享 target 与统一锁协调。
