# 原生 ABI v2 二进制协议

本规范适用于 `composition_module_v2`，函数表 `version = 2`。原生模块是可信代码；二进制校验不构成恶意动态库的进程隔离。ABI v1 的 JSON 帧不受支持

## 帧与数值

每次 step 输入一个完整帧，writer 恰好返回一个完整帧。帧为 MessagePack `[2, payload]`，前两个字节必须是 `92 02`。payload 后不能有任何字节。多帧拼接、分片 writer 输出和扩展类型均不受支持

以下表中的对象均编码为 MessagePack map，字段键是字符串；列表是 array。字段顺序不影响解码，重复字段或 Map 数据键被拒绝。固定类型不接受未知字段或标签。变体标签使用下面列出的大小写敏感字符串，不能使用声明次序或整数序号

协议对象禁止 Serde 的位置数组表示，包含 Request、Response、Wire、Capability、
Contract、InterfaceId、Method、Shape，
以及 Record/Variant、Integer/Float 等变体内部的字段对象。
枚举内容先于标签出现时仍执行同样规则。
`arguments`、Wire List 和 Shape Tuple 的真正列表继续接受 array，
不使用全局禁用数组的策略

整数使用 MessagePack 整数，精确容纳 `i64::MIN` 到 `u64::MAX`。
数值必须能无损解码到声明的目标整数类型，不把负数解释为无符号数。
Wire 的 `Integer` 和 `Unsigned` 标签区分非负有符号值与无符号值。
Float 使用有限浮点数，编码器输出 float64；
解码接受有限 float32/float64，不接受 NaN/正负 Infinity。
字符串必须是 UTF-8，Bytes 必须使用 bin8/bin16/bin32，不能替换为字符串或整数数组

## 请求

所有请求字段均必填；无参数请求仍是带标签的 Map

| operation | 其余字段 |
| --- | --- |
| `Describe` | 无 |
| `Start` | `request: u64`, `target: u64`, `method: string`, `arguments: array<Wire>` |
| `Poll` | `request: u64` |
| `Resume` | `request: u64`, `result: Result<Wire,string>` |
| `Undo` | `request: u64`, `receipt: u64` |
| `Release` | `target: u64` |

例如 Describe 的完整独立 golden 帧为 `92 02 81 a9 6f 70 65 72 61 74 69 6f 6e a8 44 65 73 63 72 69 62 65`

## 响应

| state | 其余字段 |
| --- | --- |
| `Description` | `contract: Contract` |
| `Pending` | 无 |
| `HostCall` | `target: u64`, `method: string`, `arguments: array<Wire>` |
| `Complete` | `result: Result<Wire,string>`, `receipt: u64 或 nil` |
| `Released` | 无 |

Result 是恰好一个键的 Map：成功为 `{"Ok": Wire}`，失败为 `{"Err": string}`。`receipt` 是必填字段，即使结果失败也不得跳过；存在回执时宿主保留逆操作，不能因输出类型校验失败而丢弃

## Wire

Wire 是带 `kind` 字段的 Map，除 `Null` 外还必须有 `value` 字段

| kind | value |
| --- | --- |
| `Null` | 无 value 字段 |
| `Bool` | bool |
| `Integer` | i64 |
| `Unsigned` | u64 |
| `Float` | 有限浮点数 |
| `String` | string |
| `Bytes` | bin |
| `List` | array<Wire> |
| `Map` | map<string,Wire> |
| `Record` | `{"type_name": string, "fields": map<string,Wire>}` |
| `Variant` | `{"type_name": string, "case": string, "value": Wire}` |
| `Host` | Capability |
| `Guest` | Capability |

Capability 为 `{"id": u64, "contract": Contract 或 nil}`。
Contract 沿用 `composition_compat::Contract` 的命名字段 Serde 描述：
`interface`、`types` 和 `methods`；InterfaceId 为 namespace/name/major，
Method 为 arguments/output，Shape 沿用其显式字符串变体描述。
宿主仍执行原契约和指纹校验，不把数据 Map 升格为能力

ID 只在当前模块实例的委托表中有效。Host/Guest 是不同能力域，同一个数字不表示相同授权。原始 owner/origin/epoch 和代码租约不编码为可伪造的指针；它们由宿主实例、能力表及现有对象管理保持。根 target 0 不能通过 Release 删除

## 严格限制

| 资源 | 上限 |
| --- | --- |
| 帧字节数 | 16 MiB |
| payload 嵌套深度 | 64，payload 根为 0，每经过 map 值/array 元素增加 1 |
| 单个 map/array 项数 | 65,536；map 的一对键值计一项 |
| 值节点数 | 262,144；map 键不另计值节点 |
| 单个字符串字节数 | 1 MiB，包含字段键与标签 |
| 单个 bin 字节数 | 8 MiB |

完整预扫描先检查长度声明、UTF-8、重复键、深度和节点预算，再让 Serde 分配值树。容器声明还必须满足剩余字节至少够放每个项的最低编码。编码 writer 在增长前检查帧预算，增量解析容器/blob 头部，在递归进入子容器或复制 blob 前检查深度、项数和长度，输出再执行同一预扫描

输入容器在建立键集合前，还检查每项至少一个值节点是否能放入剩余节点预算。输出 writer 在读取节点标记时累计同一节点预算，map 的键不计入值节点；容器头部的最小节点需求超限时立即失败

Serde 默认枚举 identifier 也可能接受整数序号，
因此预扫描明确拒绝 `kind`/`operation`/`state` 的整数标量值，
不让已知序号绕过字符串标签规则。这不限制同名业务字段：
业务字段值始终是带标签的 Wire/Shape Map

Rust `codec::decode` 仅接受实现 `ProtocolDecode` 的协议根，
提供上述八类协议对象的严格读取器。
原生边界独立读取共享契约的嵌套形状，避免其他存储或文本格式的 Serde 宽松行为进入 ABI；
共享 Shape 变体变化时必须同步读取器与完整变体测试。
此约束不改变同进程契约表示和调用生命周期

未知标签/字段、重复键、截断、尾随字节、非有限浮点、坏版本、错误类型、
非法 UTF-8、MessagePack 扩展与保留标记均失败，不降级为 JSON 或空值。
CodecError 区分 Limit、Truncated、Trailing、Version、Invalid、DuplicateKey 和 Schema；
宿主以 NativeProtocol 返回编码/解码故障

## 调用顺序与故障

Start、Poll、Resume、Undo、Release 的调度语义不随载体变化。Resume 只能恢复实际等待宿主回复的请求；重复在途 request 被拒绝。Undo 的 request 不能覆盖在途调用；重复 request 不消费 receipt，一次性 receipt 的失败执行也不允许自动重试

step 状态码：`0` 成功，`-1` 无效实例/指针或过长输入，
`-2` 请求解码失败，`-3` 响应编码失败，`-4` unwind panic。
宿主仍分别使用 NativeAbi、NativeProtocol、NativeRemote 和 UnsupportedAbi
区分 ABI 执行、帧协议、远端操作和加载版本错误

输出编码失败也不能清空已经登记的逆操作。ABI 故障或损坏响应时宿主保留 Session 和库代码，清理失败不能强行卸载。writer 的源指针只在回调期间借用，宿主立即复制，内存仍由分配者释放
