# 工具定位与分页（2026）

工具由角色白名单、任务上限及实时权限共同约束。以下示例仅适用于已授予的工具，
`tools.capabilities`可解释当前主体的角色限制、任务上限、缺失组件和字段策略。
解释结果属于预检，实际调用仍复核权限与代次。`tools.list`返回有效工具目录及Schema，
原名称`component.list`已移除；该目录代表可调用工具，宿主组件图属于独立管理能力。

## 工具能力分组

角色可同时声明`tools`与`capabilities`，例如`["builtin.read"]`选取文件读取工具。
组支持显式工具、嵌套组和混合集合，稳定去重并保留来源链。
授予组依然受角色读写执行标志、任务上限和字段策略限制。
动态服务器组先登记候选，再由可信用户按精确revision批准；新增成员需重新审查。
配置片段、内置组清单与MCP接入见[能力目录](../agent/CAPABILITIES.md)。

## 文件读取

```json
{"path":"src/lib.rs","start_line":40,"end_line":80,"limit":20}
```

行号从1开始。`limit`限制行数，`max_bytes`限制UTF-8字节，`max_chars`限制Unicode
标量；长行可在行内拆页。将结果的`next`完整传入下一次调用的`cursor`，保留path，
避免手算字节或从第1行重读。结果的`start_line`和`start_line_byte`才是实际页首坐标。
`complete`只表示所选范围已经返回，`total_lines`未知时为null。
来源变化报`SourceChanged`，从第一页重新定位后再续读。

图片仍返回附件引用，图片与文本分页参数混用报`InvalidArguments`。
授权工作区内的绝对路径与相对路径等价；越界、缺失、路径格式及权限问题分别保留
`FileAccess`的具体分类。符号链接逃逸和特殊文件受到原路径边界约束。

## 字面搜索

`fs.search`按literal语义查找文本，返回路径、行号及上下文，直接用坐标调用
`fs.read`取证。续页将`next`原样传入`cursor`，保留查询与范围。
页内零匹配属于结构化结果；`complete=false`时继续翻页才能判断整个范围。

## 历史恢复

```json
{"run":19,"call":"read_1","part":"output","offset":0,"limit":1024}
```

`run`是执行尝试ID；`call`是该Run的工具审计ID，稳定消息身份另见metadata。
工具可选择output、arguments或error；字符串正文按原文返回，对象正文编码为一层JSON。
原始错误类型同时保留在metadata.error_kind，error正文可分页恢复。

```json
{"run":19,"message_start":0,"message_limit":1,"offset":0,"limit":1024}
```

消息序号message_start从0开始，也可通过message指定稳定消息ID。
消息范围按稳定owner扩展完整工具组，metadata保留配对身份及来源。
正文统一位于text，offset/limit单位为Unicode标量，next_offset指向下一页，
续页回传version以检测来源变更。metadata与parts独立描述消息和正文位置，
正文块只返回数量，避免绕过分页重复传输正文。
每一页重新核对归属、授权和墓碑；分页恢复沿用源删除错误。

## 展示与跨语言

展示器按返回坐标标行号，标记行内续片及未完成状态；旧结果缺少complete时显示
完整性未知。详情中的原始JSON保留游标，折叠展示不会改变工具记录。
原生、Lua与FFI共用ToolOutput的Data结构，未知partial保持原值。
协议身份及往返夹具见[Agent协议](../agent/PROTOCOL.md)。
