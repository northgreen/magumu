# 网络生命周期审计

公开模块：`magumu_agent::network_audit`，源码位于`agent/src/network_audit/`
组件身份为`network.audit/v1`，使用现有`composition_host::Application`

## 宿主装配

```rust,ignore
use magumu_agent::network_audit::{self, Client, Mode, Settings};
network_audit::install(
    &application,
    Settings { mode: Mode::Required, ..Settings::default() },
    Some(private_state_directory.join("network-audit")),
).await?;
let audit = Client::new(application.clone());
```

应用配置根字段`network_audit`与Settings同源，严格拒绝未知字段、null及越界值。
正式宿主在Adapter装配前安装到用户状态目录`network-audit/`，与日志开关独立。
`root=None`用于显式内存宿主与测试。`ensure`只在服务缺席时装配默认
内存实现；正式持久化宿主应在内置Adapter安装前显式调用`install`
每条记录上限4096字节，默认保留1024条、24小时，最多4096条、七天
目录0700，文件0600，单写者文件锁、原子替换及文件/目录刷新确认
达到容量时淘汰最早已结束记录；在途记录保留，容量耗尽显式拒绝

## MCP/OAuth与其他受管HTTP客户端

```rust,ignore
use magumu_agent::network_audit::{Purpose, correlate, Correlation};
let result = correlate(source, audit.observe(
    Purpose::OAuth,
    endpoint,
    |meter| async move {
        let mut response = http_request.send().await.map_err(map_transport)?;
        meter.headers(response.status().as_u16());
        while let Some(chunk) = response.chunk().await.map_err(map_transport)? {
            meter.chunk(chunk.len());
            consume_original_bytes(chunk)?;
        }
        Ok(())
    },
)).await;
```

`Client::observe<T, F>`接受返回`magumu_agent::Result<T>`的异步闭包
每次真实HTTP请求单独调用，包含重试和OAuth刷新请求；上层重试循环保持原样
`Meter`只累计状态、应用层响应字节和块数，存储空间与响应长度无关
`correlate(Correlation, future)`显式传递关联；跨`spawn_local`时重新包装
原生模型请求通过ModelRequest.audit显式穿过core及异步任务边界；
Worker绑定真实project/agent/task/run/session，Provider分配逻辑request并递增attempt。
失败记录追加RetryDecision，包含是否调度、首事件锁存和退避毫秒数。
项目字段仅接受最多128位十六进制稳定身份，未知关联保留`None`
`endpoint`仅提取`http`/`https`，原URL、路径、查询及URL哈希均排除

闭包内部包含原取消/超时选择；审计包在该选择外侧，以保存取消终态
required开始写盘失败返回`Error::NetworkAuditBeforeSend`，闭包尚未运行
required终态写盘失败返回`Error::NetworkAuditAfterSend`，请求可能已发生副作用
业务自身失败保持原错误，审计保存失败通过`gap`及`gaps`查询
接受begin后的core作用域清理回执保证缺少finish时标为`Interrupted`
重开持久存储时同样标记上次进程遗留的在途记录及缺口

直接组件消费者使用生成的`NetworkAuditClient`：

- `mode() -> Mode`
- `begin(Start) -> Result<u64, Failure>`，附core清理回执
- `finish(id, Outcome, Progress) -> Result<(), Failure>`
- `page(after, limit) -> Result<Page, Failure>`，`limit`为1..100
- `retry(request, attempt, RetryDecision) -> Result<(), Failure>`

这些签名的外层均有`composition_compat::Result`；调用方须区分组件传输失败
`Page.next`是续页after游标，`gaps`是当前实例写入缺口数，`evicted`是淘汰数
分页查询只读取记录，禁止为检视重发HTTP请求

## 覆盖与隐私边界

当前实际接线：内置Chat Completions、Responses生成的每次HTTP尝试、
两种内置Adapter的`/v1/models`逐页发现、语义embedding/rerank及使用这些
受管模型和语义服务的知识维护
低层独立`HttpModel::new`需要显式`with_network_audit(Client)`注入
第三方Adapter、第三方扩展自发IO及独立HTTP SDK无法由此组件强制拦截
MCP/OAuth用途枚举与受管客户端已提供，协议接线由相应所有者完成

当前仅采集固定类型元数据，任何请求/响应正文、Authorization、Cookie、
OAuth code/access_token/refresh_token、图片及opaque reasoning均无落盘入口
JSON/SSE坏帧及跨块半帧也不会传入审计存储
显式内容采集、安全JSON/SSE协议投影、TUI检视与导出属于后续接线范围
审计数据与tracing独立，关闭诊断日志保持审计行为
