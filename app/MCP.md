# MCP服务器

客户端固定官方`rmcp 3.12.0`，支持stdio与Streamable HTTP，复用原
Application、Tools、字段权限、角色和任务上限。服务器说明作为外部数据，
客户端没有sampling、elicitation或roots反向能力

## 配置

`mcp`由独立组件Schema声明，拒绝未知字段。服务器默认停用；
可信静态配置中的`enabled: true`才允许自动启动，凭据缺失时保持停用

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
- `/mcp resources SERVER [CURSOR]`：查询一页资源元数据
- `/mcp read SERVER URI`：把明确选中的文字资源作为用户正文提交
- `/mcp prompts SERVER [CURSOR]`：查询一页提示词元数据
- `/mcp prompt SERVER NAME [ARG=VALUE ...]`：展开所选预设作为用户正文

资源URI只属于远端域，不作为本地文件路径。预设原角色作为数据标签保留，
没有system注入；未适配的二进制资源及非文字预设明确返回`InvalidOutput`

工具名是服务器和真实远端名称的稳定摘要，描述保留完整来源。
open/approve显示精确名称及generation，用户仍须把名称加入角色工具集合；
目录注册本身从未扩大角色或委派权限

服务器listChanged立即使旧批准失效，受管任务响应通知刷新候选。
未变化工具保留generation，删除或修改项撤回旧回执，新增项等待批准。
分页最多64页和1024工具，重复游标及重复名称明确拒绝

## 结果与权限

远端工具默认Execute，remote hints不会生成自动授权规则。
真实执行经过Tools、工作区锁后字段策略和任务上限复核。
isError映射为类型化工具失败；图片有界解码后导入AttachmentStore，
历史保存ImageRef，其他结构化内容沿原结果保留

显式Draft 2020-12使用标准校验器，支持本地$defs/$ref、oneOf和条件组合。
未知约束、外部引用、未支持方言、超大或过深Schema在注册时拒绝

OAuth及HTTP逐请求审计接入尚待完成，当前认证支持显式环境Bearer
