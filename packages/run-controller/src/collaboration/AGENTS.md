# 群协作运行接线

稳定群成员、具名集合、结构化提及、群消息、投递事实与错误 DTO 归
`packages/session-api/src/collaboration/`。成员、路由、可见性、投递与协作任务规则归
`packages/collaboration/src/`，算法在冻结输入上产生候选。
本目录导入领域类型和扩展 trait；运行私有 Actor 持有实际队列、会话、Run、
租约和修订，提交前复核实时授权与取消，checkpoint 后确认事实。

- `packages/session-api/src/collaboration/`声明稳定DTO、动作和结构化错误，输入拒绝未知字段
- `packages/collaboration/src/`处理成员及管理员权限、修订比较、提及展开去重、字面兴趣词和传播预算
- 领域测试使用生成数据核对成员变化、接收者、预算和失败时状态保持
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
定向入口为cargo test -p magumu_collaboration --lib及
cargo test -p magumu_run_controller --test collaboration。
app的群命令是独立组件，持有自己的Buffer和注册回执，绘制路径仅消费准备值。

TODO：补齐暂停或禁用收件者的显式重试，以及跨群转发的来源和共享预算链。
自动成员规则、小模型兴趣路由、群Task和MR继续由各自完整切片接入。
