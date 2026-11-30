# MCP服务器

客户端固定官方`rmcp 3.12.0`，支持stdio与Streamable HTTP，复用原
Application、Tools、字段权限、角色和任务上限。服务器说明作为外部数据，
客户端没有sampling、elicitation或roots反向能力

## 安装与加载

2026 年的官方发行包将 MCP 实现放在独立的 `magumu_mcp_module` 动态库中，
普通宿主仅链接严格配置和管理 DTO 合同。网络、stdio、OAuth 和工具发现由
动态库专属 Tokio reactor 执行，所有工具继续使用同一个宿主工具目录

模块只从实际可执行文件邻接的官方 `release-manifest.json` 解析，并在加载前
核对路径和摘要。项目目录中的同名模块无法覆盖官方实现。发布清单缺失报告
`OfficialManifestMissing`，模块未登记报告 `OfficialModuleMissing`，文件缺失
报告 `OfficialArtifactMissing`；配置检查和 Schema 查询保持离线，不加载扩展

应用组合根在退出、前台失败或后续装配失败时先关闭 MCP 管理和审计 pump，
排空会话与代码租约后才冻结原 Application。模块没有另一套 Actor、权限或
Journal，服务器组批准仍通过原可信命令确认

## 配置

`mcp`由独立组件Schema声明，拒绝未知字段。服务器默认停用；
可信静态配置中的`enabled: true`才允许自动启动，凭据缺失时保持停用

以下示例是应用配置的MCP片段；完整应用配置仍须提供`roles`与`providers`，
没有模型时可以明确写`providers: []`，管理命令仍然可用

```json
{
  "mcp": {
    "servers": {
      "local": {
        "enabled": false,
        "connection": {
          "transport": "stdio",
          "settings": {
            "command": "/absolute/path/to/server",
            "args": ["--stdio"],
            "directory": "/absolute/workspace",
            "environment": {"API_TOKEN": "MY_MCP_TOKEN"},
            "lifecycle": "initialize",
            "startup_ms": 10000
          }
        }
      }
    }
  }
}
```

HTTP服务器使用下列`connection`：

```json
{
  "transport": "streamable_http",
  "settings": {
    "endpoint": "https://mcp.example.org/mcp",
    "allow_private": false,
    "bearer_env": "MY_MCP_TOKEN",
    "lifecycle": "discover",
    "startup_ms": 10000
  }
}
```

`transport`与`lifecycle`分别配置，任何传输均可明确选择传统`initialize`
或2026-07-28逐请求`discover`。禁止隐式降级，两条生命周期都有独立对端测试。
`startup_ms`默认10000毫秒，仅约束握手，不充当工具总时限

stdio的程序和argv原样传递，没有shell求值。仅继承PATH、SYSTEMROOT、
WINDIR和LANG，其他环境按名称显式映射

HTTP拒绝URL内的userinfo、query及fragment。默认只允许公有地址，
本地或内网必须明确开启`allow_private`，明文HTTP仅允许回环地址。
连接前解析并固定DNS结果，禁用环境代理；重定向须通过SDK同源规则。
Bearer只引用环境变量名，Debug隐藏端点和凭据。404会话过期直接失败，
禁止SDK重新初始化后重放工具；关闭会话发送原session标识的DELETE

## 管理命令

- `/mcp list`：查询已声明的服务器，名称参与参数补全
- `/mcp open SERVER`：明确启动所选服务器，仅生成候选
- `/mcp approve SERVER`：批准当前候选进入原工具目录
- `/mcp refresh SERVER`：复核候选，新增和修改项继续等待批准
- `/mcp close SERVER`：先撤回工具，再排空会话与进程
- `/mcp load SERVER FILE`：用户显式批准读取声明文件并准备候选；工具仍需approve
- `/mcp save SERVER FILE`：以0600保存当前独立声明，拒绝覆盖已有文件
- `/mcp login SERVER`：开始显式OAuth，显示用户手动打开的授权URL
- `/mcp authorize SERVER`：领取已完成回环回调的授权；尚未完成时明确提示
- `/mcp logout SERVER`：取消待决授权、撤回工具并清除私有token
- `/mcp group SERVER`：把当前工具集合登记为`mcp.SERVER`候选能力组，返回revision
- `/mcp group-approve SERVER REVISION`：经Coordinator与Journal确认批准精确修订
- `/mcp group-revoke SERVER`：经相同可信入口撤销组批准
- `/mcp resources SERVER [CURSOR]`：查询一页资源元数据
- `/mcp read SERVER URI`：把明确选中的文字资源作为用户正文提交
- `/mcp prompts SERVER [CURSOR]`：查询一页提示词元数据
- `/mcp prompt SERVER NAME [ARG=VALUE ...]`：展开所选预设作为用户正文

资源URI只属于远端域，不作为本地文件路径。预设原角色作为数据标签保留，
没有system注入；未适配的二进制资源及非文字预设明确返回`InvalidOutput`

工具名是服务器和真实远端名称的稳定摘要，描述保留完整来源。
open/approve显示精确名称及generation，用户仍须把名称加入角色工具集合；
目录注册本身从未扩大角色或委派权限

所有子命令来自统一语法声明，服务器名参与补全，revision校验为正整数。
资源URI、预设正文和原始参数尾部按字面处理。动态load只属于可信用户控制面，
模型工具没有此管理服务；文件读取上限2MiB，拒绝重复键、未知字段和非法Schema。
stdio相对工作目录按声明文件目录固定，显式程序路径也在此边缘规范化。
save只保存环境变量引用和连接声明，绝无token或密钥值；保存本身不会扩大角色权限

服务器listChanged立即使旧批准失效，受管任务响应通知刷新候选。
未变化工具保留generation，删除或修改项撤回旧回执，新增项等待批准。
分页最多64页和1024工具，重复游标及重复名称明确拒绝

能力组与服务器信任分别批准。角色通过`capabilities`选择组，可用自定义组嵌套
`mcp.SERVER`；启动配置的`external_capabilities`明确预留动态组身份。
group只登记候选，只有group-approve确认后才供后续模型请求选择；字段规则和
task ceiling继续复核。目录成员改变会撤销旧组批准，旧工具generation立即失效，
新增危险工具须重新审查；关闭服务器同步退役组owner

## 结果与权限

远端工具默认Execute，remote hints不会生成自动授权规则。
真实执行经过Tools、工作区锁后字段策略和任务上限复核。
isError映射为类型化工具失败；图片有界解码后导入AttachmentStore，
历史保存ImageRef，其他结构化内容沿原结果保留

显式Draft 2020-12使用标准校验器，支持本地$defs/$ref、oneOf和条件组合。
未知约束、外部引用、未支持方言、超大或过深Schema在注册时拒绝

## OAuth与网络审计

HTTP服务器声明可增加`oauth: {"client_id": "公开客户端身份", "scopes": ["read"]}`。
这是与`connection`同级的服务器字段；oauth和bearer_env互斥，OAuth服务器启动
保持停用，用户login并完成手动授权后再open。省略client_id时由官方SDK动态注册

官方SDK负责S256 PKCE、state、issuer、授权码和refresh。授权URL只供发起用户
显示，从未自动开浏览器；回环随机端口检查GET、精确Host、callback路径及重复
参数。回调等待120秒，logout与应用退役回收监听器及待决state。
私有token存储在用户状态目录`magumu/mcp/oauth`，Unix目录0700、文件0600，
原子替换与文件锁保护刷新；其他平台当前明确拒绝本地token持久化。
用户显式open可恢复同服务器/端点域的凭据，issuer变化交SDK撤销；logout先关闭
会话，再取消token取得并删除持久凭据。401直接失败，禁止刷新后重放工具副作用

MCP的POST、GET/SSE、DELETE及OAuth发现、注册、授权码、refresh逐请求复用
原network.audit服务。Send SDK通过有界broker回到宿主LocalSet，begin确认后
才准许发送，结果与流结束分别提交终态；stdio进程没有伪造的HTTP记录。
OAuth边缘提供真实HTTP状态与消费字节；MCP SDK解析边缘提供协议结果投影，
SDK隐藏的成功HTTP状态及原始编码字节保持未知，禁止合成为虚假计数。
审计进度可选计数在JSON中为`null`，检视显示`Unknown`；真实零字节保留数字0。
Bearer与token登记到原脱敏表，授权码、Cookie、敏感URL和原始SDK错误不写日志。
审计查询、内容采集范围与导出沿应用网络审计设置，不新建旁路日志

动态部署为审计保留组件拥有的持久 session 和独立在途 pump；每个实际请求
单独持有 core 回执，终态保存后及时归还准入配额。HTTP 工具请求绑定原 Tools
冻结的 agent/task/run，后台 GET、目录查询和 OAuth 保持各自的真实关联
