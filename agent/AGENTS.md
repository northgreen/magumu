# 最小 agent 执行内核

包名 `magumu_agent`，Rust 2024。Loop可通过`new(Application)`在主域执行，
也可通过`in_domain(LocalHost)`在固定worker的Tokio LocalSet中执行。
模型、工具和回调通过受管代理进入所属域，沿同一应用的core图记账。

## 职责

- `content`：消息、工具调用与配对回复、内容块和受管图片引用
- `model`：中立模型请求、用量绝对快照、续写信封与明确结束原因
- `interfaces`：宏生成的准备、模型、工具、事实、事件及取消能力
- `engine`、`batch`、`observation`：模型工具循环、批次模式、事件收集、
  事实屏障与执行 Scope 排空
- `memory`：内存消息会话和事实确认，供独立使用与示例装配

会话 DTO、公开错误和受管控制客户端归 `magumu_session_api`；任务规则归
`magumu_tasks`，上下文投影、压缩与恢复算法归 `magumu_context`，协作规则归
`magumu_collaboration`。Run 准入、实时授权、审批、租约、取消、排空及
checkpoint 原子提交归 `magumu_run_controller`。HTTP 与供应商策略归 `magumu_model`，
文件、进程、附件存储及 LSP 实现归 `magumu_tools_provider`。
这些实现通过受管契约接入内核。

## 执行不变量

请求确认后准入模型，助手调用确认后准入工具，完整批次确认后准备
下一轮。执行 Scope 排空后记录最终事实。所有接受的工具调用均有
配对结果；异常模型终态保留部分正文并停止工具准入。

用量分项保留未知与零的区别；后到事件替换绝对快照。图片引用只
携带元数据，`source` 为展示标签。Replay 的 Debug 隐藏载荷。
业务运行身份与 `ExecutionId` 分开，由外围映射。
`agent.kernel.failure_kind/v2`的Interrupted表示当前请求中断，事实确认后
继续由TurnSource选择下一轮；Cancelled保持整次执行终止含义。

## 验证

```sh
cargo test -p magumu_agent
cargo run -p magumu_agent --example memory
```

新增状态与接口须提供属性测试或隔离本地交互覆盖。使用根共享
`target`，由 Cargo 自身协调构建；debug关闭，增量设置沿用根profile。
运行验收使用固定私有安装副本。
