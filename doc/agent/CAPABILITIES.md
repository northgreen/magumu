# 工具能力目录

能力只选择工具，角色权限位、任务继承上限、字段规则和人工确认仍决定执行权。
内置分组使用精确名称：builtin.read、builtin.write、builtin.execute、
builtin.collaboration、builtin.recovery、builtin.knowledge、builtin.components、
builtin.resources、builtin.directory。

## 配置

角色保留显式tools，并按声明顺序合并capabilities。
成员kind明确为tool或capability，name是精确身份，说明文字只用于展示。

```json
{
  "capabilities": [{
    "name": "user.review",
    "description": "读取与历史恢复",
    "members": [
      {"kind": "capability", "name": "builtin.read"},
      {"kind": "tool", "name": "history.read"}
    ]
  }],
  "external_capabilities": ["mcp.local"],
  "roles": [{
    "name": "reviewer",
    "system_prompt": "只读取工作区",
    "tools": ["tools.capabilities"],
    "capabilities": ["user.review", "mcp.local"],
    "write": false,
    "execute": false,
    "manage": false
  }]
}
```

这是可嵌入应用配置的agent字段片段。格式与中文字段说明从AgentSettings、Role和
Definition的同一Schema导出，拒绝未知字段。未知组、循环、深度超过16、同名冲突
明确失败；每组至多256成员，目录至多256组，单次展开至多8192节点。
工具稳定首次出现去重，保留所有来源链；直接tools授权的链为空。

external_capabilities显式预留启动发现的身份，尚未发布时对应选择为空，
该声明本身没有批准工具成员。组件完成发现、登记候选并获得可信批准后才发布工具。
builtin.*与user.*禁止普通扩展登记，内置身份也禁止用户配置覆盖。

## MCP及外部组件

目录在Coordinator之前独立装配，持有同一Application，避免依赖环。

```rust,ignore
let directory = capability::Directory::with_external(
    &settings.capabilities,
    &settings.external_capabilities,
)?;
capability::service::install(&application, directory.clone()).await?;
let tools = Tools::in_application(application.clone())
    .with_capabilities(directory);
```

外部组件依赖agent.capabilities/v1，用service::contract()获得统一契约。
生成的service::CapabilityServiceClient::register(Definition)返回
composition_compat::Result<magumu_orchestration::Result<u64>>，业务值是候选revision。
注册回执属于调用者真实core身份；登记必须发生在服务器长寿命owner，
短查询Scope结束会同时撤销其登记。Candidate提供精确定义、revision和approved。
普通协议没有发布批准方法，也没有宿主组件图管理接口。

可信宿主审查候选后调用：

```rust,ignore
client.command(Command::ApproveCapability {
    name: "mcp.local".into(),
    revision,
}).await?;
```

该命令成功确认等待Journal检查点。RevokeCapability{name}撤销动态组并持久化。
Snapshot.capability_grants保存精确Definition和revision；重连只恢复相同定义，
新增或修改任何成员均需重新批准。owner退役即时失效；退役回执仅撤销自身注册instance。
即使恢复同一批准revision，新注册也有独立instance，旧请求无法转交后继owner；
Run已见同名工具的generation也始终固定。
ACP外部Agent是执行主体，不参与普通本地工具组展开。

## 执行与缓存

每次请求准备冻结Selection来源链与ToolSpec generation，发布新候选无法扩大
已经冻结的请求。下一次请求可接收新批准，Run已见同名工具的generation始终固定。
上下文异步投影提交前复核角色、来源、lease与revision；
目录变化拒绝旧候选并重新准备。执行、工作区锁后与Lua准备后沿同一实时策略复核。
字段拒绝优先于YOLO；批准工具组不会批准字段或危险执行。

RequestRecord.selection持久保存冻结来源，tools.capabilities只解释当前主体声明，
tools.list只公布角色/任务过滤后的工具。tool_selections是展示投影，不是执行凭证。
物化以前缀中的工具名称、说明、输入Schema及顺序识别ToolsChanged。
仅来源修订或注册代次变化时继续复用前缀，最新来源摘要随投影更新；
候选提交和执行仍复核各自冻结的来源及代次。
