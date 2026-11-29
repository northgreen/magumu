# MCP服务器

当前客户端通过官方`rmcp 3.12.0`连接已批准的stdio服务器，复用应用的
Application、Tools、字段权限和任务工具上限。服务器说明始终作为外部数据，
客户端没有sampling、elicitation或roots反向能力

## 配置

`mcp`是独立组件配置段，格式由组件Schema生成；未知字段会被拒绝。
服务器默认停用，`enabled: true`只适用于宿主已经认可的静态配置来源

```json
{
  "mcp": {
    "servers": {
      "local": {
        "enabled": false,
        "stdio": {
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
```

`command`和`args`原样传入，程序自行解释argv；宿主绝无shell求值。
环境只继承PATH、SYSTEMROOT、WINDIR和LANG，其他环境逐项显式映射。
凭据引用缺失时自动启动保持停用，用户补齐环境后可手动连接

`initialize`是明确的传统会话握手；`discover`明确选择2026-07-28逐请求
发现生命周期，绝无隐式降级。两条路径分别有独立Python对端测试。
`startup_ms`默认10000毫秒，只约束初始握手；工具执行沿用Run取消信号，
没有借握手默认值设置工具总时限

## 管理命令

- `/mcp list`：查询已声明的服务器名称，名称参与参数补全
- `/mcp open SERVER`：显式启动所选声明，仅生成工具候选
- `/mcp approve SERVER`：批准当前候选进入工具目录
- `/mcp refresh SERVER`：复核候选，新增和修改项仍需批准
- `/mcp close SERVER`：先撤回工具注册，再排空会话和进程
- `/mcp resources SERVER [CURSOR]`：查询一页资源元数据
- `/mcp read SERVER URI`：将明确选中的文字资源作为用户正文提交
- `/mcp prompts SERVER [CURSOR]`：查询一页提示词元数据
- `/mcp prompt SERVER NAME [ARG=VALUE ...]`：展开所选预设作为用户正文

资源URI始终属于远端服务器，宿主不会把它解释成本地文件路径。
提示词原角色会作为数据标签保留，绝无system注入。暂未适配的二进制资源
及非文字提示词返回显式`InvalidOutput`，禁止静默丢弃载荷

工具名采用服务器身份和真实远端名称的稳定摘要，完整来源显示在描述中。
`open`和`approve`的返回值显示精确工具名及generation；用户仍须显式将该
名称加入角色工具集合。注册行为本身从未扩大角色或委派任务的权限

服务器`listChanged`通知立即使尚未复核的旧批准失效；受管维护任务响应通知
刷新候选。未变化的工具保留generation，删除和修改项撤回原回执，新增项
等待用户批准。目录分页最多64页、1024个工具，重复游标和重复名称明确拒绝

## 结果与权限

所有远端工具默认属于Execute能力，注解从未生成自动授权规则。
真实调用经过原Tools执行器、工作区锁后的字段策略和任务上限复核。
远端`isError`映射为类型化工具失败；图片经有界解码导入AttachmentStore，
历史保存ImageRef，其他结构化内容沿原结果保留

工具参数采用自包含Draft 2020-12校验，支持`$defs`、本地`$ref`、
`oneOf`、组合与条件约束等标准关键字。未知约束、外部引用、未支持方言、
超大或过深声明均在注册时拒绝。远端结果Schema同样必须通过注册校验

HTTP/OAuth传输仍待完成，当前配置只接受stdio声明
