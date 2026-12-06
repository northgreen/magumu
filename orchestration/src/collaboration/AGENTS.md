# 群协作领域

本目录拥有群成员、具名成员集合、结构化提及、原始群消息和投递事实。
`State`的同步操作只维护这些值；实际队列、会话、Run和持久确认由外围Actor组合。

- `types.rs`声明稳定DTO、动作和结构化错误，输入拒绝未知字段
- `state.rs`处理成员及管理员权限、修订比较、提及展开去重、字面兴趣词和传播预算
- `tests.rs`使用生成数据核对成员变化、接收者、预算和失败时状态保持
- `../collaboration_engine.rs`从可信用户或实际工具运行签发作者来源，预检全部接收者后共同建立消息与初始投递
- `../collaboration_delivery.rs`沿原ConversationTurn/FIFO插话路径保留稳定input ID，在原文进入Session时一起记录Inserted及来源
- `../collaboration_tools.rs`声明group.read、group.send、group.manage的完整Schema，跨工具管理动作明确拒绝

用户未提及时发送给显式协调者；Agent未提及时只命中有效成员配置的兴趣词。
显式提及优先，个人和具名集合合并去重，自身从接收者中移除。
预算默认8跳、每个根消息累计64份投递，创建时可显式指定。
角色工具权限与群内成员资格分别校验，成员身份本身不授予工具执行权。

群消息保存完整原文和附件引用；工作会话独立保存实际接收内容。
撤员取消相关在途运行、撤销未消费输入，原始历史继续保留。
工作投影、ctx和history读取按当前成员重新检查相关来源。
模型读取群历史使用group.read；可信用户的/group视图拥有宿主管理权限。
处理完成须由实际Agent显式提交Acknowledge，原文插入和处理回执分别记录。

源码与测试只在独立工作区修改，编译复用项目唯一根target。
定向入口为cargo test -p magumu_orchestration --lib collaboration::tests及
cargo test -p magumu_orchestration --test collaboration。
app的群命令是独立组件，持有自己的Buffer和注册回执，绘制路径仅消费准备值。

TODO：补齐暂停或禁用收件者的显式重试，以及跨群转发的来源和共享预算链。
自动成员规则、小模型兴趣路由、群Task和MR继续由各自完整切片接入。
