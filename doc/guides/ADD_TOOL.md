# 新增工具

读者：准备给 agent 增加一个内置工具或动态工具的人。
前置：[ARCHITECTURE](../overview/ARCHITECTURE.md) 的“一次对话的生命周期”、
[工具参考](../app/TOOLS.md)、`agent/src/tools.rs`。

## 1. 选择形态

| 形态 | 适用 | 入口 |
|---|---|---|
| 内置 Rust 工具 | 需要访问宿主能力、工作区、进程或附件 | `agent/src/tools.rs`、`agent/src/tools/builtin.rs` |
| 动态组件工具 | 通过 Lua/native 组件安装，运行时可加载或退役 | `agent.tools/v2` 契约与 `Tools::register_service` |

两条路径共用同一套 `ToolSpec`、权限检查、工作区锁和调用记录。

## 2. 定义 ToolSpec

```rust
ToolSpec {
    name: "example.count".into(),
    description: "统计文件行数".into(),
    input: json!({
        "type": "object",
        "properties": {"text": {"type": "string"}},
        "required": ["text"],
        "additionalProperties": false
    }),
    output: json!({
        "type": "object",
        "properties": {"lines": {"type": "integer"}},
        "required": ["lines"],
        "additionalProperties": false
    }),
    permission: Permission::Read,
    parallel: true,
    default_policy: None,
    generation: 0,
}
```

规则：

- `name` 最多 31 个 ASCII 字母、数字、点、下划线或连字符。
- `input`/`output` 使用受支持的 JSON Schema 2020-12 子集；未知关键字直接拒绝。
- `permission` 取 Read、Write、Execute、Manage；执行边缘还会复核实时规则。
- `parallel: false` 让包含该工具的整批串行；工作区锁始终生效。
- `generation` 由 `Tools::register` 分配，调用方填 0 即可。

## 3. 实现 Tool

```rust
struct CountLines;

impl Tool for CountLines {
    fn execute(
        &self,
        ctx: ToolContext,
        args: Value,
    ) -> LocalFuture<Result<Value>> {
        Box::pin(async move {
            let text = args["text"]
                .as_str()
                .ok_or_else(|| Error::Protocol("text 必须是字符串".into()))?;
            // 文件类工具先经工作区服务解析路径，并检查 ctx.cancel。
            let lines = text.lines().count();
            Ok(json!({"lines": lines}))
        })
    }
}
```

要点：

- `ToolContext` 提供真实主体、agent、task、run、已授权工作区、取消信号和进度通道。
- 参数由目录边缘按 Schema 校验；实现内仍需检查路径、大小和类型边界。
- 失败保持原子性；写入可能已发生时返回 `PartialEffects`，调用方不会自动重试。
- 需要图片或结构化输出时实现 `execute_content`，返回 `ToolOutput`。
- 进度写入 `ctx.progress`，不要直接写终端。

## 4. 注册

```rust
let registration = tools.register(spec, CountLines)?;
```

- `Registration` 必须保持存活；drop 会撤销该代次并请求退役。
- 同名重复注册返回 `duplicate tool`；替换工具产生新代次，旧快照不会重定向。
- 内置工具加进 `Tools::builtins_with_attachments` 的清单；动态工具走
  `agent.tools/v2` 的注册契约。

## 5. 让角色可见

工具注册不会自动授权。还需要：

1. 在角色 `tools` 或能力组中加入工具名。
2. 按需添加 `permissions` 规则；默认策略由 `default_policy` 或类别决定。
3. 确认宿主保留名（`agent.*`、`component.*`、`history.read`、ctx 工具）没有被占用。

模型只看到角色过滤后的工具列表；执行时会再次检查实时角色、委派上限、租约和注册代次。

## 6. 测试

```sh
cargo test -p magumu_agent
cargo test -p magumu_agent --test component_tools
```

覆盖：

- Schema 校验：缺字段、未知字段、错误类型。
- 权限：允许、拒绝、YOLO 只跳过询问。
- 取消：在途调用收尾且不重试写操作。
- 工作区：越界路径、符号链接逃逸、共享锁。
- 代次：同名替换后旧句柄失败。

涉及界面的工具再加 `python3 app/tests/pty_components.py` 或对应 PTY 脚本。

## 7. 同步文档

- 工具目录与权限说明：[doc/app/TOOLS.md](../app/TOOLS.md)
- 工具执行与上下文约束：`agent/AGENTS.md`
- 用户可见行为变化：`doc/app/WORKFLOW.md` 或对应操作文档
- 新增配置字段时走 [ADD_CONFIG_FIELD](ADD_CONFIG_FIELD.md)

## 8. 清单

- [ ] `ToolSpec` 名称、描述、Schema 完整
- [ ] `Tool` 实现处理取消、边界和部分副作用
- [ ] 注册回执生命周期正确
- [ ] 角色白名单与权限规则已更新
- [ ] 定向测试与 PTY 通过
- [ ] 工具文档已同步
