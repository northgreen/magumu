# 项目知识与后台维护（2026）

应用把项目事实、note、primer与可检索原文保存到独立SQLite，不把知识库塞进业务Snapshot。会话原文仍以Journal为恢复依据

## 存储与权限

项目库位于系统state目录的`knowledge/<repository-digest>.sqlite3`。Git linked worktree使用同一common-dir身份；JJ工作区解析仓库指针。事实在同仓库共享，note保留工作树/会话作用域。更换配置文件位置不会改变项目库身份；`--memory`使用内存库，不读写已有项目知识库

`ctx_memory`、`ctx_note`、`ctx_search`、`ctx_reduce`、`ctx_expand`必须显式加入角色的`tools`白名单。写事实和note同时要求实时写权限；搜索预览、读取和分页恢复重新检查当前项目、agent、任务及来源授权。模型不能自行指定principal或通过伪造路径获得别的项目原文

事实支持write/update/archive/merge/get；note支持记录、修改、查询和dismiss。检索覆盖项目条目和已持久化会话原文，排除当前可见消息；结果携带稳定来源锚点，`ctx_expand`按原文分页，不用摘要重构内容。撤权后不能继续取得预览或全文。源删除保留墓碑，重建索引不会复活被删除内容

`ctx_reduce`只排队投影操作，原文确认持久化后才应用；回收不删除Journal，也不重放工具。刚恢复的证据受保护，不能把排队成功描述成已经节省输入token

## 显式开启后台

省略根`knowledge`使用默认关闭。关闭时不创建后台维护任务、不发送后台模型HTTP；`/knowledge-status`显示开关、预留额度、实际usage及最近错误类型，不显示事实或原文正文

开启时提供完整严格对象，例如：

```json
{
  "knowledge": {
    "enabled": true,
    "model": "provider/fast",
    "schedule_ms": 3600000,
    "lease_ms": 120000,
    "window_ms": 86400000,
    "max_request_tokens": 16384,
    "window_tokens": 131072,
    "window_money_micros": 2000000,
    "price_per_million_micros": 1000000
  }
}
```

`model`必须引用已装配的模型；此处报价仅为格式示例，须按供应商实际最高计费单价设置。`schedule_ms`、`lease_ms`、`window_ms`使用毫秒；token与微货币额度是两个独立上限。未知字段、重复JSON键、无效时间窗、零token限额或未知报价配合货币限额均拒绝。配置改变后重启生效

调度器启动后即检查任务，再按周期运行。每次请求前持久预留输入加输出的最坏额度，维护请求与前台共用宿主Model/Adapter及并发槽。响应必须包含实际usage；未知usage不发布结果。取消、崩溃不退款，保守预留不是供应商账单，也不表示未知价格免费。没有货币上限时可把两个货币字段设为null，仍受token窗口限制

后台只读不可变闭合前缀，不获得前台管理工具。Historian生成一至四层摘要，由协调器核对来源revision/digest/generation后提交投影；SQLite发布记录不等于投影已提交。持久publication身份防止重启后重复消费。去重、核实、过期和primer使用有证据的事务发布；smart-note目前仅支持`file_exists:项目相对路径`，拒绝逃逸项目根的条件。关闭应用先撤销维护授权、取消请求并等待回收

## 当前边界

应用默认使用本地FTS检索；embedding/rerank的可注入实现位于知识库接口，尚无应用配置入口。Git提交检索、任意外部smart-note条件、跨项目画像与自动改文件均未接入，不能当作已经支持

SQLite删除不等于磁盘安全擦除，WAL与备份保留边界见[知识库指南](../knowledge/README.md)。所有自动测试使用临时库和本地回环模型，不访问真实用户知识、密钥或付费服务
