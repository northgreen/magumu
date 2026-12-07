# 上下文计算

包名 `magumu_context`。本包拥有历史投影、物化、压缩、来源恢复、预算和提示词算法。
会话、消息与候选数据使用 `magumu_session_api` 的唯一声明；模型计数和摘要通过
`ContextModel` 注入。状态方法使用扩展 trait，由调用方显式引入。

本包只产生候选，运行控制器负责提交时复核 Run、租约、修订、实时授权和取消状态，
并等待持久确认。原始历史由会话保存，上下文仅改变模型所见投影。
算法不得依赖运行控制器、应用装配或界面，也不得用 JSON 往返处理类型依赖。

外层模型失败通过 `Failure::Host` 保留完整类型及载荷，其他失败由本领域明确分类。
图片成本、计数权重及工具顺序保持原协议含义。

验证入口：

```sh
cargo test -p magumu_context --lib
cargo clippy -p magumu_context --lib -- -D warnings
```
