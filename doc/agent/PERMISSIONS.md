# 统一工具权限（2026）

每次模型工具请求都经过 `agent.policy/v2` 的实际 core 组件，包括只读工具、
上下文工具与 agent/component 特殊管理分支。该组件同时发布受限的
`agent.permission_control/v1`，拥有命令声明、参数语法与执行含义；TUI仅登记
描述和转交调用。普通组件清单无法申请该控制能力，模型工具目录也没有策略写入口

权限状态复用 `Snapshot.approval` 和原 Journal 检查点。索引只保存编译结果，
没有独立持久状态；可信命令在检查点成功后确认。已开始执行的 effects 由 core
按原生命周期排空，策略变更阻止之后的准入和尚在等待的请求

## 硬边界与作用域

先检查角色精确白名单和 write/execute/manage 标志、父任务授权与 ceiling、
任务 lease、取消、工具注册代次。工作区路径和执行锁沿原有受管工具入口检查

策略按 agent 状态 → workspace 状态 → role → user 根配置 → tool 默认依次查找，采用第一个有
结论的范围；同一范围命中的拒绝优先。条件未命中继续外层范围。缺少结论时，
Read沿用默认允许，Write按角色confirm_write决定，Execute/Manage及现有特殊
管理动作维持人工确认。所有默认允许也记录检查结果

YOLO和旧自动批准规则只替代人工确认，明确拒绝及硬边界始终先执行。普通人工
批准仅适用于本次调用。等待批准、等待工作区锁、异步Lua准备结束后均复核实时
权限；YOLO开启会唤醒已有批准等待，撤销自动授权会阻止排队中的副作用

`Role.tools` 与 `Role.capabilities` 只选择候选能力。
`Role.permissions` 是独立的字段规则数组，默认 `[]`，显式 `null` 被拒绝。
角色规则使用本页相同的 Rule、字段 Matcher、正则预算及 Allow/Deny/Ask 流程，
规则中的 allow 无法加入候选工具或越过 write/execute/manage 硬边界。
confirm_write 保留写入的默认确认要求；YOLO 只满足产生的 Ask

当前授权域先按上述五层求值。父任务的实时角色、内部子 agent 的父 Run 域和
每份 `Task.ceiling` 各自求值，最终逐域求交：任一 Deny 拒绝调用，任一尚待
确认的 Ask 保留确认要求。子角色 allow 或免确认默认值无法消除父域的拒绝
和确认。冻结 ceiling 使用创建时的完整 Role.permissions 与确认位，单独匹配
自身规则；无命中时沿冻结能力和确认要求，子域 agent/workspace 规则无法覆盖
这份冻结上限。实时父角色后续放宽也保留已冻结的上限

模型通过 `agent.handoff` 请求交接时，Task.handoff_ceilings 以来源 Run ID
保存完整角色和已经展开的精确工具集合。连续交接逐份累积；当前执行者、各个
来源主体的实时策略、每份冻结交接角色及原委派 ceiling 独立求交。
来源主体的局部确认设置继续参与自动批准，接收方的宽松默认值无法消除它。
这些记录随 Task 持久化并通过 `agent.task/v3` 跨语言传输，恢复校验来源 Run。
可信用户的普通交接也保留既有上限；需要独立重新授权时显式创建新的根任务

可信 `UpdateRole` 校验完整角色后提升原 `Snapshot.approval.revision`，复用原
Policy 单写者刷新编译索引并唤醒待批准调用。批准唤醒、锁后、Lua 准备后重新
准入；模型投影冻结同一权限修订，发布前修订变化时重建候选。审计与
`/permission explain` 用 `source=role` 和原 rule ID 表示角色规则来源；
`tools.capabilities` 的带参数解释包含 policy 来源、规则和修订

角色策略发布前完成修订检查和编译索引准备，准备失败保留原角色。
发布后重检待批准调用；路径规范化等匹配错误以原类型化错误终止对应等待，
拒绝该调用并保存交互终态，已成功发布的角色更新保持成功结果。
这些待批准调用的局部失败随同策略修订进入检查点

角色没有 extends 配置。任务委派保存 authority 与 ceiling，恢复保留冻结规则，
启动配置决定实时角色；JSON 旧角色缺少 permissions 时恢复为空数组。
角色提示词编辑以完整 Role 字段做 CAS，工具/能力/规则顺序及权限位均参与比较。
`system_prompt_file` 在 Role 配置校验边缘要求 UTF-8 路径

## 角色规则示例

以下完整角色选择读取与补丁能力，并对规范路径中的 secrets 目录拒绝写入。
规则条件先规范化文件路径；同一工具的其他路径按默认确认要求处理

```json
{
  "name": "scoped-writer",
  "system_prompt": "检查并修改获准的项目文件",
  "tools": ["fs.read", "fs.patch"],
  "capabilities": [],
  "permissions": [{
    "id": "protect-secrets",
    "tool": "fs.patch",
    "effect": "conditional_deny",
    "condition": {
      "kind": "all",
      "fields": [{
        "path": ["arguments", "path"],
        "normalize_path": true,
        "test": {"op": "regex", "value": "[/]secrets[/]"}
      }]
    }
  }],
  "write": true,
  "execute": false,
  "manage": false,
  "confirm_write": true
}
```

高优先级可信 agent/workspace allow 可覆盖当前实时角色的 deny，符合首命中范围
合同。YOLO 处于字段规则之后，角色 deny 在 YOLO 下保持。冻结 ceiling 的拒绝
独立保留；父域也分别接受自身范围规则检查

## 用户配置

应用严格JSON的根字段 `permissions` 默认为空数组；显式null被拒绝。
每条规则的tool是精确工具名，id在同一范围唯一。四种effect为：

- `allow`：直接允许
- `deny`：直接拒绝
- `conditional_allow`：条件命中时允许
- `conditional_deny`：条件命中时拒绝

直接策略的condition须省略或为null；条件策略必须提供condition。
以下例子允许读取规范目录里的路径，并拒绝特定程序：

```json
{
  "permissions": [
    {
      "id": "read-notes",
      "tool": "fs.read",
      "effect": "conditional_allow",
      "condition": {
        "kind": "all",
        "fields": [
          {
            "path": ["arguments", "path"],
            "normalize_path": true,
            "test": {"op": "regex", "value": "^/work/project/notes/"}
          }
        ]
      }
    },
    {
      "id": "deny-shell",
      "tool": "process.exec",
      "effect": "conditional_deny",
      "condition": {
        "kind": "any",
        "fields": [
          {
            "path": ["arguments", "program"],
            "test": {
              "op": "enum",
              "value": [
                {"type": "string", "value": "sh"},
                {"type": "string", "value": "bash"}
              ]
            }
          }
        ]
      }
    }
  ]
}
```

此处程序名枚举只匹配实际字段字符串，无法取代进程沙箱或完整shell语义分析

## 字段、null与正则

path是逐段对象键或数组下标，例如 `["arguments","args","0"]`。
可信元数据字段包括tool、workspace、agent、task、run、generation、permission。
参数位于arguments内，调用者参数无法覆盖这些元数据

- `{"op":"missing"}`：字段缺失时命中，显式null不会命中
- `{"op":"null"}`：只匹配显式null
- `{"op":"eq","value":{"type":"string","value":"cargo"}}`：类型化相等
- `enum`：任一类型化标量相等即命中，拒绝空枚举
- `regex`：只对字符串执行；缺失、null、数字、对象、数组均未命中

标量type支持null、boolean、integer、unsigned、number、string。
integer/unsigned保留完整整数精度；number仅接受绝对值小于2^53的有限数字，
大整数应显式使用整数类型。字符串最长8192字节。
字符串正则最长4096字节，在规则更新时编译，匹配时复用；正则NFA与DFA编译
预算各1MiB。每范围最多128规则、256字段、16个正则；每组1至64字段，字段路径
最多16段、每段128字节，枚举最多64项。all要求全部命中，any要求任一命中

`fs.*` 的 arguments.path始终规范化并复核工作区边界；自定义工具的其他路径字段
可通过normalize_path开启同一处理。规则比较值使用规范绝对路径，路径逃逸直接
拒绝。normalize_path省略时为false，仅对自定义字段保留原始字符串语义

## 可信用户命令

```text
/yolo on --workspace
/yolo off --agent 2
/permission list
/permission explain
/permission set [{"id":"deny-write","tool":"fs.patch","effect":"deny"}]
/permission --workspace clear
```

`/permission`的范围选项位于操作之前，省略时选择当前agent。
set替换该范围完整字段规则集合，clear清空该范围字段规则；规则语义由权限组件
的同一解析器实施。`/permission explain`展示最近20条脱敏检查及rule/revision/来源。
工作区YOLO开关重置已有agent局部YOLO值，字段规则和Legacy规则保持原值

## 工具发布与持久状态

`ToolSpec.default_policy`可省略或为null，表示保留能力类别默认确认。提供规则时
所有tool必须等于该工具的精确名称。发布时校验，按工具注册代次缓存编译结果；
同名新代次无法复用旧执行授权。wire使用`agent.tool_spec/v2`，旧结构化客户端
须重新编译；JSON持久记录缺少该字段时恢复为None

`approval.workspace.rules`和`approval.agents[id].rules`继续表示Legacy整份参数
紧凑JSON正则，对象键递归排序，数组顺序与字符串原值保持。
排序规则独立于依赖的preserve_order特性，权限匹配不随其他协议SDK改变。
原规则ID、YOLO值、局部
覆盖与审计记录保持。旧检查点新增permissions/audit默认为空、revision默认为0

显式转换Legacy规则时，先用`/permission set`声明精确字段条件，验证匹配和拒绝
行为后，再用`/approve remove ID`删除旧规则。两套规则并存期间，字段拒绝优先
阻止执行；`/approve clear`仅清除Legacy规则，无法清除字段拒绝

权限错误通过`Error::PermissionRejected(PermissionDenied)`保留HardBoundary、
FieldRule、Human、Stale、Generation分类。历史PermissionDenied字符串仍按原值
恢复。审批审计保留最近4096条，记录主体、工具、能力类别、修订、来源及ruleID；
日志和新权限审计均省略参数值、完整命令及密钥
