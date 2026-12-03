# 网络请求审计

`magumu_orchestration::network_audit` 提供应用 `network.audit/v1` 合同门面；
审计设置、存储与脱敏由 `magumu_model::network_audit` 拥有。
所有调用复用宿主`composition_host::Application`和core作用域

中立服务使用 `model.network.audit/v1`，应用门面保持已有 `network.audit/v1`
及相关 DTO 身份。中立关联为 `AuditLink` / `TaggedId`，业务 Correlation
由外围映射。本文保留当前 `doc/agent/` 路径。

## 计数的已知性与组件契约

`network.audit_progress/v2`将`received_bytes`和`chunks`定义为可选整数。
可观察到原HTTP响应时填写真实计数，已到达响应头且正文为空时为`Some(0)`；
SDK只交付解析后协议消息时为`None`。持久JSON分别编码为数字或`null`，
检视显示`Unknown`，未知原发送字节和状态也保持`None`。

原持久JSON的数字仍能直接反序列化为`Some`，保留当时记录的精确值；
旧记录中曾被写成零的SDK未知量无法可靠反推，读取时没有猜测性重写。
嵌套组件类型由v1升至v2，引用该类型的契约指纹随之变化，组件客户端与宿主
须一起编译；`network.audit/v1`服务方法名保持原样，旧指纹由绑定边缘拒绝。
`orchestration/tests/audit_unknown.rs` 覆盖 null 往返和历史数字记录往返

## 配置

应用配置根`network_audit`由审计所有者声明，正式Catalog、Reader、Schema、
示例和启动DTO共用该声明，拒绝重复键、未知字段、null和越界值

```json
{
  "network_audit": {
    "mode": "required",
    "max_records": 1024,
    "retention_ms": 86400000,
    "capture": {
      "enabled": true,
      "mode": "body",
      "purposes": ["chat", "responses"],
      "max_bytes": 65536,
      "max_total_bytes": 8388608
    }
  }
}
```

默认`best_effort`、1024条、24小时，内容默认关闭。记录容量1..4096、
保留期1..604800000毫秒。开始保存失败时required返回
`Error::NetworkAuditBeforeSend`，业务闭包尚未运行；best_effort继续请求并
累计明确的`Page.gaps`。业务成功但required终态保存失败返回
`Error::NetworkAuditAfterSend`，此错误禁止重放HTTP。业务原有失败类型保留

正式宿主保存到用户状态目录`network-audit/`，与`--no-log`独立；日志开关
关闭时凭据登记仍生效。目录0700、文件0600，单写者文件锁、文件与目录同步、
元数据原子替换。重开时上次遗留的在途记录保存为Interrupted并标gap
终态记录过期在请求准入或检视时清理，正文块随记录一起回收

## 显式内容采集

`capture.enabled`默认false；开启时必须明确给出唯一用途集合
`purposes`支持`chat/responses/discovery/embedding/rerank/mcp/oauth`
`mode=structure`遮盖全部字符串，只检视字段形状
`mode=body`保留脱敏后的普通model、role、text、content和完整工具参数
界面和导出块的`mode`明确区分两者，结构投影不冒充正文

- 凭据字段、Authorization、Cookie、OAuth code/access_token/refresh_token、
  已登记密钥、URL userinfo及敏感查询始终脱敏
- body对嵌套JSON字符串继续结构解析；未知协议或坏JSON只标content_gap
- 图片、音频、opaque reasoning及加密续写内容排除
- 原JSON/SSE输入最多64KiB；body模式SSE在最多1024帧、64KiB有界缓冲内
  完整重组正文及工具参数，随后脱敏并写独立文件。超限、截断或未知事件只标gap，
  该响应的未知原始帧绝不落盘
- 单投影文件最多16000个UTF-8字节，正文分页一次只读一个块；安全JSON
  可能跨页，顺序连接页可还原安全投影
- 每记录内容上限1..262144字节，全保留窗口上限1..67108864字节；
  单记录最多256块。达到限额显式content_gap，不伪报完整捕获
- 采集只观察原始输入，不重写实际HTTP请求、模型正文或Prompt Cache键

SSE正文采集缓冲有固定上限，不随流无限增长；超出64KiB的完整流继续正常
业务消费，审计响应正文转为可检测缺口。元数据和已有安全请求正文仍保留

## TUI检视与导出

所有命令复用`/inspect`语法、候选、Control、Document与现有检视浮层，
Esc关闭，窗口滚动继续使用全局快捷键与现有窗口视口

```text
/inspect network
/inspect network list AFTER
/inspect network body ID PART
/inspect network export ID /绝对路径/audit.jsonl
```

列表每页20条，显示request、attempt、用途、状态、字节、真实身份、重试决定
和缺口；`next`用于下一页AFTER。正文页号PART从0开始，显示方向与采集方式
检视、分页和导出均只读取审计，不触发额外HTTP
导出使用create_new、0600、逐块JSONL与显式同步，拒绝覆盖既有文件和符号链接；
失败移除本次创建的残片。导出只含已脱敏记录/正文，不包含原始载荷

## SDK复用API

应用 SDK 门面依赖 `magumu_orchestration`，完整签名位于
`orchestration/src/network_audit/`；中立审计 API 位于
`model/src/network_audit/`，使用 `magumu_model::Result` 和 `AuditLink`。
下例使用应用门面的业务类型；`perform_request` 代表集成方的受管传输操作。

```rust,ignore
pub type SecretRegistry = Arc<RwLock<Vec<String>>>;

async fn install_with_secrets(
    application: &Application,
    settings: Settings,
    root: Option<PathBuf>,
    secrets: SecretRegistry,
) -> magumu_orchestration::Result<()>;

let audit = Client::new(application.clone());
audit.register_secret(new_token).await?;
let result = correlate(source, audit.observe(
    Purpose::OAuth,
    endpoint,
    |meter| async move {
        // 在受管传输边缘记录真实响应状态、字节及完整 JSON/SSE 帧。
        // 取消和超时在操作内部收尾，observe 随后保存终态。
        perform_request(meter).await
    },
)).await;
```

- `Client::observe<T,F>(&self, Purpose, &str, impl FnOnce(Meter)->F)`异步返回
   `magumu_orchestration::Result<T>`，F的输出为相同业务Result
- 应用门面的 `Meter::headers(u16)`、`chunk(usize)` 累计真实响应状态和应用响应字节/块；
  发送入口及编码体计数由模型领域传输边缘登记，HTTP 客户端类型留在模型领域
- `Meter::json(Direction, &[u8]).await`仅接受完整JSON文档
- `Meter::value(Direction, &serde_json::Value).await`有界序列化请求对象
- `Meter::frame(&[u8]).await`仅接受完整SSE data JSON，body模式重组后才保存
- `Client::register_secret(String).await`登记后续凭据，复用宿主共享内存表
- `Client::page(after, limit)`、`record(id)`、`body(id,index)`、
  `export(id,&Path)`提供只读检视与显式导出
- `Client::retry(&Correlation, RetryDecision).await`追加重试判定
- `correlate(Correlation,future)`跨异步任务须显式继承；原生模型使用
  `ModelRequest.audit`穿过core调度，不依赖task-local隐式传播

每次真实HTTP单独observe，包括重试、分页和token刷新。begin是准备阶段，
`Progress.send_invoked`明确是否已经调用真实发送入口；禁止把准备失败记录
当作已发送请求。sent_bytes只计应用层编码体，不含HTTP framing、头或压缩

审计能力包含跨agent的请求信息，仅由可信宿主授予。普通组件清单不能
请求`network.audit/v1` 或发布同名服务；全产品批准仍由原信任机制控制。

直接组件消费者使用生成的`NetworkAuditClient`：mode、begin、finish、page、
record、retry、captures、capture_mode、capture、capture_stream、content_gap、
body、register_secret。外层为composition_compat::Result，业务失败为内层
Result<_,Failure>。begin附core清理回执，缺席finish时保存Interrupted
后端最多32个已接受阻塞工作，begin准入最多32项，饱和显式Capacity与gap；
终态排队等待空位后确认，不因队列满丢回执

## 精确覆盖边界

内置Chat/Responses逐次生成、models发现逐页、embedding、rerank，以及使用
这些受管服务的知识维护均已接入。Worker冻结真实project/agent/task/run/session，
Provider为逻辑request分配身份并递增attempt，失败后记录首事件锁存、是否调度
与延迟；费用准入、timeouts和首事件禁止重试继续由原执行路径决定
发现和语义协议缺少业务身份时保持None，不伪造Run；其HTTP仍有独立request身份

中立模型通过 `magumu_model::Factory` 的显式审计客户端参数接入；
传输实现留在 `model/src/transport/`，应用业务关联由外围桥转换
第三方Adapter、扩展或独立SDK自发IO无法由此组件强制拦截；TUI明确提示该边界
MCP/OAuth提供公开接入API及内容策略，实际协议产品须在自身HTTP边缘调用
本组件不提供OS级网络封锁，也不声称任意第三方网络均受强制审计
