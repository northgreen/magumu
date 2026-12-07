# 群协作

每个Agent保留自己的工作会话。群保存共同消息和投递记录，显式提及的成员在各自会话处理收到的内容。

## 创建群和发送消息

在输入框执行`/group`查看群目录，`/group 组ID`打开单群历史及投递状态。
管理操作接受严格JSON，字段拼写及重复键都经过检查。
先用已有Agent身份创建群：

```text
/group {"kind":"Create","value":{"name":"协作","coordinator":2,"members":[2,6],"budget":{"max_hops":8,"max_deliveries":64}}}
```

创建结果会显示实际群ID。将下面的`9`替换为该ID，`6`替换为实际接收者ID：

```text
/group {"kind":"Post","value":{"group":9,"text":"请核对测试结果","blocks":[],"mentions":[{"kind":"Agent","value":{"agent":6}}],"reply_to":null}}
```

同一条消息中的重复个人提及、具名组提及会合并去重。消息来源由宿主记录，正文中的身份文字仅作为数据。
用户发言省略提及时进入该群协调者的工作会话；Agent发言省略提及时按群成员的显式兴趣词匹配。
匹配采用区分大小写的逐字包含规则，未命中时保留群消息而不新增投递。

## 成员和具名组

修改操作携带目录中显示的最新`revision`。例如建立具名集合：

```text
/group {"kind":"SetMemberGroup","value":{"group":9,"revision":0,"name":"实现组","agents":[2,6]}}
```

随后通过`{"kind":"MemberGroup","value":{"name":"实现组"}}`提及集合。
`UpsertMember`同时记录显式成员来源、自动来源、管理资格和兴趣词：

```text
/group {"kind":"UpsertMember","value":{"group":9,"revision":1,"member":{"agent":6,"manager":false,"explicit":true,"automatic":false,"interests":["测试"]}}}
```

群协调者保持管理资格；其他成员按当前授权判断读取、发送和管理操作。
撤员使用`RemoveMember`。原文持续保存，后续模型请求和历史检索重新核对成员资格。

## 投递和处理

目录显示每个接收者的工作会话和稳定输入身份：

- `Queued`：已接受，等待进入工作历史
- `Inserted`：原文已进入工作历史，附实际序号
- `Processed`：接收Agent通过`Acknowledge`明确提交处理回执
- `Blocked`：成员移除、接收者禁用或会话变化等原因阻止当前投递

写盘确认后，消息及初始投递身份一同保存。工作历史追加与`Inserted`标记在同一检查点确认。
生成期间的新消息沿当前请求中断和同Run续接流程处理；工具执行期间等待完整批次收尾。
普通群消息保持会话语义。

禁用成员重新启用后，可用管理员的显式`Retry`重新提交受阻投递：

```text
/group {"kind":"Retry","value":{"group":9,"message":10,"agent":6}}
```

已经插入或处理的投递拒绝重复发送。明确清理工作会话后，原记录显示会话变化，重试绑定新的工作会话，旧历史仍保留。

## 协调者路由

群视图首次通过`/group`打开后，会合并业务变化并刷新原Buffer的正文。
后台刷新保持现有窗口、焦点和Tab；隐藏的群Buffer继续接收内容更新。
手动编辑改变版本后，自动刷新暂停以保留草稿。再次显式执行`/group`会替换为
当前群正文并恢复自动刷新。所属组件撤销时，订阅任务沿owner清理链结束。

用户的明确提及直接进入目标工作会话。其余消息先交协调者，协调者可通过
`group.send`的`Route`动作选择原消息的接收者：

```json
{
  "kind": "Route",
  "value": {
    "group": 9,
    "message": 10,
    "revision": 0,
    "routing_revision": 0,
    "mentions": [{ "kind": "Agent", "value": { "agent": 6 } }]
  }
}
```

`revision`绑定群成员与配置，`routing_revision`绑定这条消息已接受的路由次数。
运行发现提供当前示例，调用者应依据实际值提交。相同已接受决定重复提交保持幂等，
晚到的不同选择返回`Conflict`。接收者去重后沿原消息追加稳定投递，作者、正文、
附件、传播根和已有回执保持原样，新增投递继续计入原传播预算。

模型路由资格由协调者身份与当前Run的原消息来源共同决定。用户可通过`/group`
提交相同动作进行人工补位。禁用接收者保留`Blocked`记录，重新启用后沿显式
`Retry`恢复投递。`group.read`提供已接受的`routes`，可以核对实际来源和选择。

## 按角色自动参与

管理员可指定角色及兴趣词，当前和后续创建的同角色Agent自动成为参与者：

```text
/group {"kind":"SetAutomaticRoles","value":{"group":9,"revision":0,"rules":[{"role":"implementer","interests":["编译","回归"]}]}}
```

角色名称按当前目录精确匹配。自动参与保持独立的管理资格，角色命中后保留原成员的管理设置。
`group.read`和运行发现展示`automatic_sources`，其中`Managed`表示手动自动来源，`Role`表示当前角色匹配来源。
显式加入、手动自动来源和角色来源分别保留，任一来源有效时成员继续参与。

撤销角色规则会移除对应角色来源。明确撤员同时记录排除身份，后续创建其他Agent仍保持该撤员结果。
通过成员管理明确重新加入后，可恢复符合规则的角色来源。
兴趣词采用逐字匹配，参与既有Agent消息路由；用户消息继续遵循显式提及和协调者入口。
Agent创建、自动成员及其来源一起进入首次持久检查点，恢复沿当前角色身份同步成员事实。

## 群任务

群消息可以显式关联Task。创建动作给出正文、验收条件、来源消息、依赖和预算。
`start`明确选择创建后是否立即开始；`assignee`留空时须保持`start: false`。
`reviewer`可指定另一名有效群成员独立审查，留空时由用户人工验收。

```text
/group {"kind":"CreateTask","value":{"group":9,"source":10,"title":"复现实际故障","acceptance":"提供复现、修复和恢复结果","budget":{"max_model_requests":12},"dependencies":[],"assignee":6,"reviewer":null,"start":false}}
```

先分配后开始时，用当前Task的ID和修订提交独立动作：

```text
/group {"kind":"ControlTask","value":{"group":9,"task":11,"revision":1,"operation":{"kind":"Start"}}}
```

`operation`也支持`Assign`、`Pause`、`Resume`、`Cancel`和用户的`Accept`。
分配动作写作`{"kind":"Assign","value":{"agent":6}}`。
群视图显示原Task目录中的状态、租约、预算和验收事实，普通提及继续保留消息语义。

## 模型工具

- `group.read`：读取当前有效成员可见的群历史
- `group.send`：发布结构化消息或明确提交处理回执
- `group.manage`：创建群、管理成员和具名组、暂停及重试

工具参数与`/group`使用同一`kind`和`value`结构；来源Agent和Run由实际受管调用签发。
角色工具权限和群内成员权限分别检查。管理能力继续经过既有批准流程。
传播默认最多8跳，同一根消息累计最多64份投递，群创建时可明确设置预算。

本页中的ID仅用于解释命令结构，实际操作以当前目录和确认结果为准。
