# 模型列表发现

- `mod.rs`：严格发现设置 Schema、ID-only Candidate/Candidates 与边界校验。禁止在候选中猜测上下文、输出能力或价格
- `protocol.rs`：`api.discovery_<API type十六进制>/v2` 可选组件能力；选定 Adapter 在自己的 assembly/owner 下显式声明与导出。Chat/Responses 通过 `export_openai` 共用 codec，宿主不按 API type 分支
- `http.rs`：只负责一次有界遍历，不内部重试。拒绝所有重定向与跨源分页，不转发 URL/头值/错误正文。原始重复条目也消耗配额，ID 输出按首次出现顺序去重
- `service.rs`：可信用户显式刷新；经 core require 和生成客户端调用发现协议，使用 Provider 的同一配额槽、阶段超时、凭据引用与重试策略。取消观察者先唤醒再排空 Scope；排队取消也须归还短 Scope
- `cache.rs`：来源摘要隔离、成功原子替换、失败保旧；load 仅读本地，stale 仅表示旧快照，不触发联网。缓存不发布或撤销模型

ProviderConfig的discovery参与跨语言协议，当前使用agent.provider_config/v4、
agent.adapter_open/v4和Adapter工厂major8。DiscoveryRequest/v2的固定身份为
agent.discovery_request/v2，携带provider、provider_endpoint、settings、
api_key_env、api_key和timeouts；Description与Candidates保持v1。
发现协议独立，Adapter.describe/Descriptor保持原Shape。
公开字段变化须同步主版本和指纹。

api_key支持直接字符串或argv命令，与api_key_env互斥；两者省略允许匿名。
describe及cache load/source查询仅检查静态声明，首次真实HTTP发送才获取凭据。
以Provider名称、Provider连接地址和完整来源声明共享进程内成功缓存，复用范围
包括生成、语义、发现分页及重试；成功的环境值也冻结至进程结束。
发现来源摘要覆盖完整静态来源声明，获取值仅驻留内存；重启后真实请求重新获取。
候选ID拒绝反射已登记秘密值，避免进入磁盘缓存。
秘密表256项/1MiB、来源表256项/2MiB；达到任一上限返回
Credential(RegistryFull)，旧值保留以继续保护迟到日志，已有来源仍可复用。
大量切换来源达到上限后须重启。完整格式、命令信任和错误分类见
[Provider说明](../../../../doc/dev/app/PROVIDERS.org#凭据来源与首次请求)。

实际验收：`model_discovery`（HTTP边界）、`discovery_budget`（发现与生成共享配额/排队取消）、`discovery_dynamic`（固定宿主晚编译未知发现组件）、app 的 `model_discovery_cli`（真实CLI及凭据/缓存）。动态 fixture 复用共享 target，只回收自身包产物
