# 群协作规则

包名 `magumu_collaboration`。本包拥有群成员、权限、结构化提及、消息预算、稳定投递身份、
路由去重和任务关联规则。纯状态记录由 `magumu_session_api::collaboration` 声明。
状态算法以本包扩展 trait 和自由函数提供。

`DeliveryCandidate` 保留局部读取集和实体增量，`apply_to` 校验后合并并返回投递效果。
宿主在同一次提交中复核群事实、真实执行租约、接收者会话及实时授权，
再发布队列输入和取消请求；消息去重身份与原投递顺序保持一致。
本包不得拥有运行句柄、可变总 Snapshot 或 Journal 写盘能力。

验证入口：

```sh
cargo test -p magumu_collaboration --lib
```

成员变动、自动角色、重复路由、群回复授权、候选过期及消息配额均需保留行为断言。
