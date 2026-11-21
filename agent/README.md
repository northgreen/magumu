# next_agent

为 next-agents 提供本地多 agent 执行、按角色限制的工具及任务调度

运行时区分 agent 身份、对话会话、任务归属和执行尝试，与组合内核及嵌入式 LuaJIT 一同运行在 Tokio `LocalSet` 上

## 运行

```sh
cargo run -p next-agents -- --memory
cargo run -p next-agents -- --memory --headless --prompt "检查当前工作区"
cargo run -p next-agents -- --config app/config.example.json
```

未配置 HTTP 模型时，应用使用离线演示模型，调用 `fs.list` 并报告真实结果。这是测试和演示适配器，不是推理模型

## 运行时 API

```rust,ignore
let tools = Tools::default();
let registrations = tools.builtins()?; // 工具可用期间保留注册句柄
let client = start(config, models, tools, journal, recovered_snapshot)?;
let events = client.subscribe();
let snapshot = client.snapshot().await?;
let agent = client.command(Command::CreateAgent {
    name: "审查员".into(), role: "reviewer".into(), model: "demo".into(),
    workspace: working_directory,
}).await?;
// 其他命令：CreateTask、Assign、Pause、Resume、Cancel、Handoff、Accept、Rework、Send
client.shutdown().await?;
```

必须在 LocalSet 内创建运行时。客户端命令和订阅均有界；先订阅再读取初始快照，忽略序号不大于快照的事件。接收者落后时重新获取快照。只有一个协调器持有权威状态，UI 不自行决定任务完成

组件扩展使用 [结构化协议](PROTOCOL.md)：模型、工具、Adapter、协调器与观察者接口为 v2，直接传递有类型的请求、结果、事件和错误。用户配置根仍为 version2，Journal 仍为 JSONL；Provider 的 adapter_version 默认 2，显式旧版本不会回退

## agent、任务与执行

- 角色定义系统提示词、精确工具白名单，以及读、写、执行和管理权限
- agent 实例选择角色、模型、规范化工作区及独立会话
- 任务包含目标、验收说明、可选父任务与依赖、执行者、修订号和执行权租约
- Run 记录一次尝试、模型请求的提示词和工具快照、文本、用量及终态结果

每个 agent 同时执行一个前台任务。不同 agent 在全局和单模型限额内并行。规范化工作区根路径存在重叠时，只要任一角色可写，就互斥执行；只读角色可以共享目录树

任务由 Unassigned（未分配）进入 Queued/Blocked（排队/阻塞）、Running（执行中），最后进入 AwaitingReview（待验收）。必须显式验收才完成；返工产生新的尝试。暂停、取消和交接请求等待在途工作返回；旧 Run 停止后才转移执行权。旧交互不能应用到后续租约

暂停以合作式方式结束当前尝试。恢复时利用已记录对话和工具结果开启新尝试，不恢复任意挂起的原生调用栈，也不自动重放工具。后提交的显式取消会覆盖待处理的暂停或交接意图

邮箱消息具有结构，并作为数据加入接收者下一轮模型上下文。委派任务继承工具和执行权限上限。公开 Client 是可信用户控制接口；模型工具不能伪造发信者或任意管理命令

`create_worktree` 或 TUI `/worktree` 创建 Git/Jujutsu 工作区，不重置现有文件。任务完成不会自动合并代码。创建实现 agent 时指定独立路径，再通过正常版本管理操作审查和合并

## 工具

| 工具 | 行为 |
|---|---|
| `fs.read` | 读取 UTF-8 文件，最大 1 MiB |
| `fs.list` | 返回排序后的目录项，最多 4096 项 |
| `fs.search` | 字面文本搜索，最多 200 个匹配、访问 10000 项；跳过版本管理目录、构建目录和符号链接 |
| `fs.patch` | 只有完整预期内容精确匹配时，才替换整个文件 |
| `process.exec` | 显式程序与参数数组，不隐式使用 shell；始终需要授权 |
| `agent.send` | 发送有关联身份的 agent 消息 |
| `agent.delegate` | 在继承权限内创建和分配子任务 |
| `agent.create` / `agent.handoff` | 经授权创建 agent 或转移执行权，不扩大调用者角色权限 |
| `component.list` | 查看已注册工具定义和代次 |
| `component.load` / `component.retire` | 经授权动态注册或退役 Lua 工具 |
| `agent.ask` | 等待用户回答 |
| `history.read` | 有界读取原始消息和工具结果，检查 agent 与任务访问权限 |

工具定义包含严格输入输出模式、注册代次、权限和并行策略。支持的 JSON Schema 2020-12 子集为：type、description、properties、required、布尔 additionalProperties、items、enum、minimum/maximum、minLength/maxLength、minItems/maxItems。`$schema` 只能指定 2020-12 方言。未知关键字直接拒绝，不静默忽略

工具名最多 31 个 ASCII 字母、数字、点、下划线或连字符，以便在供应商函数名限制内无冲突编码。宿主保留 agent.*、component.* 和 history.read。在当前明确子集中，整数字段必须使用 JSON 整数表示，不把小数或指数浮点编码强制转换为 ID

模型请求只包含当前有效角色允许的工具。执行时在用户授权和工作区锁等待后，重新检查实时角色、委派上限、任务租约和工具代次。注册新工具不会自动授权；同名替换产生新代次，不把旧快照悄悄重定向到新实现

仅当整批工具均声明为可安全并行的只读操作时，最多四个工具并行；其他批次串行。不可并行工具共享规范化工作区锁

工具输出记录与模型呈现分离。超过 8 KiB 的输出转换为有界预览及 `(run, call)` 历史引用。文件和进程适配器还有独立上限；进程 stdout、stderr 各捕获最多 256 KiB，并明确标记截断。进度有界，中间片段可合并或丢弃，最终结果保留

取消进程时终止并回收进程树，Unix 使用进程组，Windows 使用 taskkill。取消不代表已写文件或外部副作用被撤销，不自动重试写操作

非零退出返回 `CommandFailed`，携带有界 stdout、stderr 和退出状态。原生工具 panic 或可能发生部分文件写入时返回 `PartialEffects`，避免误判为尚未执行、可安全重试

## Lua 工具

通过 `/load app/tools/greet.json` 加载严格 JSON 定义，或配置 `lua_tools`。源码返回 `function(arguments, context)`，生成可表示为 JSON 的结果

宿主使用现有兼容层 Loader、全新 LuaJIT 状态和调用级内核 fiber。输入输出都是显式、有所有权的值。每次调用结束即清理，不积累到 agent 退出

工具配置关闭 JIT，限制 16 MiB 内存，安装全局协程指令 hook：最多 200 万条指令，状态生命周期墙钟预算为 2 秒。移除文件、OS、package、debug 和 JIT 全局项；输出必须通过结果，不能 print。这是可信代码的合作式限制，不隔离恶意原生代码或任意阻塞 C 函数

通用 Lua 后端仍单独提供完整合作式组件 API。当前 agent Lua 工具配置只暴露输入输出服务，不隐式授予 shell 或文件系统权限

## 上下文压缩

原始会话消息保持完整。每轮请求重新组装宿主与角色规则、实时任务和权限状态、可见工具快照、历史摘要及近期原文

预算使用模型适配器计数器；默认采用保守 UTF-8 字节上界。扣除输出预留、工具模式和安全余量后，先逐级缩减可恢复的长工具结果预览，保留调用配对、成功或失败标志及原始消息索引，不修改原始历史。通过 `history.read` 的 run、message_start、message_limit 选择原文，再用 offset/limit 分页。模型被告知当前 Run ID；此读取仍受角色和任务权限约束

最新完成的工具批次优先保留完整正文，包括刚通过 history.read 恢复的内容；旧工具历史先缩减，恢复说明只在宿主规则中提供一次，避免占位信息反过来耗尽预算。硬预算仍不足时，先将较早的助手长说明改为带原始消息索引的摘录，保留全部用户原文及工具调用结构；最新批次确实仍无法容纳时才截取正文，且保留非空摘录，不降为纯引用。预算预览不能作为权限拒绝的证据

投影后输入仍超过预算 80% 时尝试自动压缩。用户消息保留原文；不可再缩减的内容仍超预算时返回 `ContextBudgetExceeded`

压缩选取较早、已闭合的历史前缀，保持工具调用与结果成组，并保留最近四条消息。按有界片段摘要原始记录，关闭工具；来源范围和摘要值由宿主固定，不以模型是否逐字输出英文章节名作为有效性条件。候选摘要保留来源摘要值、范围、生成器和上下文版本。失败、取消或超预算候选不替换旧版本；生成前再次检查重建请求预算

自动压缩最多等待 30 秒，期间界面明确显示压缩阶段。压缩失败或候选不合预算时，如果原投影请求仍在预算内，就保留旧上下文继续生成并记录警告；若仍超预算则明确报错。取消请求不会被降级逻辑吞掉

摘要是可能出错的笔记，不是权威状态。任务归属、权限和工作区从实时状态读取。`history.read` 恢复细节；F7 查看摘要来源，F8 查看实际提示词与工具快照

`/rebuild` 停用已有摘要，供下一次从原文重建，但不删除摘要和原始历史。之后可以基于原始消息重新压缩

## 模型适配器

`HttpModel` 支持 OpenAI 兼容 **Chat Completions SSE**：分片 UTF-8、工具参数增量、usage、协议错误及取消。在线传输时，工具名无冲突映射为供应商允许的名称

配置使用version2的Provider/Model结构：Provider选择组件提供的Adapter并配置端点、鉴权、超时和重试；Model定义远端ID、上下文和输出预算。agent以provider/model寻址，切换时预算同步变化。密钥从环境读取，不写日志。内置API type仅实现Chat Completions SSE与Bearer鉴权，其他协议通过Adapter组件接入；配置与扩展契约见[Provider指南](../app/PROVIDERS.md)

测试使用本地回环模拟服务器。真实付费调用需要用户配置，测试套件不会发起

非成功 HTTP 响应返回 `ModelHttp`，包含状态码与有界的服务端错误说明；优先提取 JSON 的 error.message，并在离开适配器前遮蔽密钥回显。模型没有返回文本或工具调用时，执行以显式协议错误结束，不会静默完成。对话区显示最近 Run 的错误及可能已有的部分回复，agent 列表显示 FAILED

## 持久化

默认按工作区把日志放在 XDG_STATE_HOME、LOCALAPPDATA 或 `~/.local/state/next-agents` 下。`--journal PATH` 指定文件，`--memory` 禁用磁盘持久化

JSONL 日志使用独占锁。持久化业务检查点保存原始消息、任务状态、调用结果、授权、摘要和请求快照。文件超过 32 MiB 时原子压缩冗余旧检查点；最新检查点仍包含完整保留的业务历史

Journal通过core受管服务和有序提交泵写入；等待磁盘期间仍可读取快照、取消任务。命令、授权和交互回答的确认必须等到对应检查点落盘，写入失败明确停止新工作。组件epoch、对象句柄与进程内诊断身份不进入恢复记录

恢复仅丢弃撕裂的末行。未完成执行和任务标记为 Interrupted（已中断），原排队任务转为 Paused（已暂停），等待显式恢复；待处理交互过期。**绝不自动重放工具**。已完成和待验收结果仍可查看；恢复的 agent 必须引用已配置角色、模型和有效会话

这是本地执行宿主，不是恶意代码沙箱或分布式调度器。外部工具副作用需要自己的幂等与补偿机制，版本管理合并保持显式
