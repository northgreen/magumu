# 任务规则

包名 `magumu_tasks`。本包拥有任务图、祖先预算、开始门控、拆分、完成、停止与审查规则。
状态声明使用 `magumu_session_api`；输入为只读快照，输出为任务域增量与明确宿主请求。

`TaskDecision::apply_to` 在写入前完整核对序号、任务修订与租约及受影响 Agent 修订。
检查失败保持原状态，重复候选被拒绝。仅修改候选涉及的任务、元数据及队列字段；
会话历史与群状态保持原位。禁止复制整份 Snapshot 作为任务候选。

实际 Run 准入、重新分配、取消排空、跨领域提交与 Journal 确认由宿主完成。
本包不得依赖运行控制器或应用。领域 Failure 到调用层错误使用穷尽映射。

验证入口：

```sh
cargo test -p magumu_tasks --lib --test rules
cargo clippy -p magumu_tasks --lib -- -D warnings
```
