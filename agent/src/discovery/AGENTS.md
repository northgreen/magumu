# 模型列表发现

- `mod.rs`：严格发现设置 Schema、ID-only Candidate/Candidates 与边界校验。禁止在候选中猜测上下文、输出能力或价格
- `protocol.rs`：`api.discovery_<API type十六进制>/v1` 可选组件能力；选定 Adapter 在自己的 assembly/owner 下显式声明与导出。Chat/Responses 通过 `export_openai` 共用 codec，宿主不按 API type 分支
- `http.rs`：只负责一次有界遍历，不内部重试。拒绝所有重定向与跨源分页，不转发 URL/头值/错误正文。原始重复条目也消耗配额，ID 输出按首次出现顺序去重
- `service.rs`：可信用户显式刷新；经 core require 和生成客户端调用发现协议，使用 Provider 的同一配额槽、阶段超时、凭据引用与重试策略。取消观察者先唤醒再排空 Scope；排队取消也须归还短 Scope
- `cache.rs`：来源摘要隔离、成功原子替换、失败保旧；load 仅读本地，stale 仅表示旧快照，不触发联网。缓存不发布或撤销模型

ProviderConfig 的 discovery 参与跨语言协议，因此使用 agent.provider_config/v2、agent.adapter_open/v2 和 Adapter 工厂 major3。发现协议是独立接口，不改变 describe/Descriptor 的旧 Shape。新增接口不能偷偷改变旧主版本指纹

实际验收：`model_discovery`（HTTP边界）、`discovery_budget`（发现与生成共享配额/排队取消）、`discovery_dynamic`（固定宿主晚编译未知发现组件）、app 的 `model_discovery_cli`（真实CLI及凭据/缓存）。动态 fixture 复用共享 target，只回收自身包产物
