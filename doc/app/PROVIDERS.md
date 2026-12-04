# Provider、模型与API type

应用与独立Keymap配置均使用当前严格声明，省略文件版本字段。请删除旧配置根的`version`及Provider中的`adapter_version`；这两个字段现在明确拒绝。根models、context_limit和output_reserve同样属于非法字段

内置 API type 包含 `openai-chat-completions` 与独立的 `openai-responses`。
Responses终态、推理续写状态、图片能力声明与剪贴板操作见[图片与Responses](IMAGES.md)

## 配置模型

```json
{
  "roles": [{"name": "reader", "system_prompt": "先检查文件再回答", "tools": ["fs.read", "fs.list"]}],
  "providers": [{
    "name": "primary",
    "adapter": "openai-chat-completions",
    "endpoint": "https://provider.example/v1/chat/completions",
    "api_key_env": "PRIMARY_API_KEY",
    "timeouts": {"connect_ms": 30000, "response_headers_ms": 180000, "read_idle_ms": null},
    "max_concurrent": 4,
    "retry": {"max_attempts": 3, "initial_delay_ms": 500, "max_delay_ms": 10000, "statuses": [429, 502, 503, 504], "transport_errors": false},
    "options": {},
    "models": [{
      "name": "fast",
      "model": "remote-model-id",
      "context_length": 131072,
      "max_output_tokens": 8192,
       "output_limit": null,
       "output_reserve": 8192,
      "parameters": {"temperature": 0.7}
    }]
  }]
}
```

用`--config 配置.json`加载，设置密钥环境变量后启动。
agent使用稳定名称`primary/fast`，例如`/model primary/fast`。
字段参考的导出步骤见[配置文档](CONFIGURATION.md#schema与编辑器文档)，
目录导入和选择见[模型目录](MODELS.md)。无模型生成返回`NoAvailableModel`；
Adapter装配和HTTP错误保持原错误

Provider名称与模型本地名称只能包含ASCII字母、数字、点、下划线和横线，组合后的provider/model完整身份最长128字节。Provider名称全局唯一，模型name在Provider内唯一；不把进程内句柄写入业务Journal。运行时载入的Provider下次启动仍需放入配置，缺失模型会明确报错，不做旧别名映射

## 凭据来源与首次请求

凭据支持以下三种声明，`api_key`与`api_key_env`互斥：

| 字段 | 格式 | 含义 |
|---|---|---|
| `api_key_env` | `"PRIMARY_API_KEY"` | 当前进程环境变量名 |
| `api_key` | `"user-supplied-bearer-value"` | 用户直接提供的Bearer值 |
| `api_key` | `{"argv":["credential-helper","token"],"timeout_ms":10000}` | 受信命令的stdout |

两字段均省略或为null时允许匿名HTTP。`api_key_env`名称须非空，
且排除空白、`=`和NUL。Bearer值须为1..16384字节的可见ASCII（`!`至`~`）。
命令对象仅接受`argv`与`timeout_ms`：argv共1..128项，首项为非全空白程序名，
全部参数均须排除NUL；时限为1..300000整数毫秒，省略默认10000。
stdout原始输出最多16KiB，末尾CR/LF会移除，再校验Bearer值。
未知字段、来源冲突、错误类型和非法值均由静态配置校验拒绝。
三种来源的完整示例见[凭据配置示例](../../app/config.credentials.example.json)。

首次真实HTTP发送前才读取环境变量或执行命令；启动、Adapter.open、token计数、
配置查询、Schema导出及发现describe/cache load/source查询仅检查声明。
Provider装配统一发布Ready，缺失环境变量在真实请求返回类型化凭据错误。
`Available`只表示服务已装配；远端认证结果由实际HTTP确定。
`MissingCredential`保留为Readiness/v1兼容变体，惰性来源装配沿Ready路径。
模型选择仍按指定模型、`default_model`、实际发布目录首项执行。

同Provider名称、Provider.endpoint和完整来源声明在进程内共享成功缓存，
覆盖Chat Completions、Responses、embedding、rerank、发现分页及HTTP重试。
语义与发现的实际请求地址可以各自配置，缓存隔离仍使用Provider连接地址。
并发首次获取串行执行，成功后环境变量与命令值均冻结；获取失败允许后续请求重取。
缓存仅驻留内存，重启后由下一次真实请求重新获取，运行期间没有周期刷新。
直接值原本由用户写入源配置；运行期缓存机制仅保留内存副本。
活跃Provider的`/provider reload 名称`提示重启；凭据轮换通过重启生效。
父shell后续修改环境变量也需通过重启传入新进程。
运行时`/provider load Provider.json`只影响当前进程，持久声明须由用户写回配置。

### 命令信任、错误与资源上限

凭据命令按独立program/args执行，stdin和stderr接到空设备，stdout有界读取。
命令拥有应用进程的执行权限，须来自用户明确批准的可信配置；自动项目来源沿用
[配置信任边界](CONFIGURATION.md#选择配置)。argv采用原样参数传递，
需要shell语法时须显式选择shell程序。取消和时限触发后先终止进程树并等待回收，
再返回`Cancelled`或`Credential(Timeout)`；命令时限覆盖执行与输出管道等待。

凭据失败使用`Error::Credential(CredentialFailure)`：
`MissingEnvironment`表示变量缺失或非Unicode，`InvalidValue`表示获取值非法，
`Spawn`、`Exit`、`Read`分别表示启动、退出或读取失败，
`OutputLimit`表示stdout超限，`Timeout`表示命令超时，`RegistryFull`表示登记满额。
原始OS错误、argv及stdout/stderr留在私有边界；Debug隐藏直接值与argv。
Authorization头标为sensitive；已登记值按最长优先脱敏，覆盖HTTP错误、
诊断文件和网络审计文本出口，发现候选拒绝反射已登记凭据的模型ID。

进程内秘密表最多256项、总值字节最多1MiB；来源表最多256项，
连接与来源声明总字节最多2MiB。匿名来源使用独立轻量状态。
达到任一上限返回`Credential(RegistryFull)`，保留旧秘密与旧来源至进程结束，
以保护迟到日志；已有来源及重复秘密仍可复用。新值登记失败会阻止其HTTP发送。
长期运行中切换大量来源达到上限后须重启，重新获取从下一次真实请求开始。

## 三层职责

- Adapter是core组件提供的API type，实现请求编码、流解析和供应商错误转换。内置组件提供openai-chat-completions；其他组件可发布新type
- Provider引用Adapter，持地址、鉴权引用、超时、重试、共享连接与并发配额
- Model持身份、上下文长度、输出上限和生成参数。多个模型可复用同一Provider和连接池

适配器按开放字符串身份和主版本解析，不依赖宿主中的协议enum或按名称switch。现有agent仍使用generate/tokens模型契约，执行循环不处理供应商JSON

Provider仅填写Adapter名称，宿主查询实际发布的工厂并解析内部major；缺失或同名多major明确报配置错误。组件目标的version描述发布的协议身份，机器代码旁声明、C ABI和contract版本继续显式校验，与用户配置文件格式分开

## 预算与参数

context_length是输入与输出的上下文总预算，必须为正整数。output_limit是可选请求上限，省略或null时使用模型max_output_tokens作为缺省值；正整数表示显式限制，不能超过模型声明能力。max_output_tokens是模型最大输出能力；未声明（省略/null）且output_limit也为空时，才不发送max_tokens，由供应商决定。建议明确填写真实模型能力，服务端自身的长度上限仍有效

output_reserve独立用于上下文输入预算，不控制模型输出。省略或null时使用已声明的max_output_tokens，未声明则预留4096；可显式指定正整数。预留不能超过声明的模型输出能力，输入预算还须容纳安全余量。切换模型后投影和摘要使用新预算，完整原始历史继续保留。内部摘要请求仍有独立的有界输出预算，不影响普通回答

结束原因使用统一ModelFinish，reason为stop、length、tool_use、content_filter、error或aborted；raw_reason保留供应商原始原因（最多128字符，不写入诊断日志）。Adapter通过ModelEvent.End发布，持久化到每次Run请求的finish与助手历史消息的finish。正常stop/tool_use允许继续，length/content_filter/error明确未完整结束，aborted表示取消；部分正文保留，异常结束的工具调用和自动重放均不执行。旧组件仅发Finished时按有无工具归一为tool_use/stop，仅[DONE]的HTTP端点也推断原因，raw_reason为空。截断摘要不能成为检查点

parameters由Adapter的参数Schema校验。内置Chat Completions支持temperature、top_p、frequency_penalty、presence_penalty、seed、stop；不能在parameters里覆盖messages、tools、stream、model、鉴权或超时。Provider的options由Adapter发布的Schema校验，内置组件接受下述prompt_cache对象

未知字段、重复身份、未知选项、无效Schema或输出预算错误都在发布前拒绝，不以供应商静默忽略作为校验通过

## Prompt Cache

缓存标记由 Adapter 组装，不保存回答或缓存授权决定；上下文预算保持不变。
用法放在 Provider 的 `options` 中，不放入模型的生成参数：

```json
"options": {
  "prompt_cache": {
    "retention": "long",
    "key_mode": "auto",
    "routing_headers": false,
    "long_retention": false,
    "anthropic_control": false,
    "stream_usage": true
  }
}
```

- `retention`：`none / short / long`，默认 `long`，请求24小时缓存保留
- `key_mode`：`auto` 只自动识别 HTTPS 官方 `api.openai.com:443`；
  `enabled` 用于已确认支持 `prompt_cache_key` 的代理；`disabled` 不发送该键。
  此项独立控制请求体缓存键，与路由头开关分开
- `routing_headers`：布尔值，默认 `false`。仅启用且 `ModelRequest.cache_key`
  存在时发送 `session-id` 与 `thread-id`，两者本轮使用同一稳定
  project/session/purpose 哈希；用途分别隔离，跨轮与重试保持稳定。
  头值采用哈希，避免直接使用 Session 数字或随机值；缺少 scope 时省略两头。
  Chat Completions 与 Responses 共用此规则，须确认中转实际透传
- `long_retention`：代理已确认支持长期保留。官方主机自动支持；
  请求 `long` 而未声明能力时退为短期，诊断记录是否实际启用长期
- `anthropic_control`：仅用于支持 Anthropic 风格断点的 Chat Completions
  兼容端点。标记首条系统规则、最后一个工具定义和最后一条非空会话消息；
  不是新增原生 Anthropic Messages Adapter
- `stream_usage`：是否发送 `stream_options.include_usage`。省略时仅官方端点、
  已启用缓存键或显式断点的端点默认发送；未知代理默认不新增该字段

OpenAI 风格长期字段是 `prompt_cache_retention: "24h"`；
Anthropic 兼容断点是 `ephemeral`，长期使用 `ttl: "1h"`。
`none` 只关闭客户端缓存标记，不能禁止供应商自身的透明自动缓存。
上述枚举和布尔字段不接受 null，未知字段和错类型在发布前拒绝。

仅 Responses 可选配置 `prompt_cache.responses`，省略时保持现有行为，
新策略默认未启用。启用时将 `prompt_cache.retention` 显式改为 `short`，
并增加：

```json
"responses": {"mode": "explicit", "ttl": "30m", "policy": "stable_prefix"}
```

`mode` 接受 `implicit / explicit`，`ttl` 接受 `30m / 12h`，
本地断点策略字段 `policy` 接受 `none / stable_prefix`，不是 `breakpoint`。
`explicit` 必须配合 `stable_prefix`，
且请求开头须有连续 system/developer 消息的 `input_text` 前缀；
在该前缀最后文本块增加原生 `prompt_cache_breakpoint`，其余原文、工具与推理项
保持原序。`implicit` 使用 `none`。此配置与 `retention: none / long`、
`anthropic_control: true` 冲突时提前拒绝；显式 null、未知字段及错类型同样拒绝。
TTL 会改变缓存写入费用：按 [OpenAI 2026 Prompt Caching 指南](https://developers.openai.com/api/docs/guides/prompt-caching)，
`30m` 为普通输入价的 1.25 倍，`12h` 为 2.5 倍，实际按所选模型价格计算。
中转须支持并透传原生字段；最终命中须检查响应 `cached_tokens`，配置本身无法保证命中。
Responses 继续使用 `store: false` 与原域 `encrypted_content` 重放，
本策略没有新增 `conversation`、`previous_response_id`、`service_tier`
或 `x-codex-turn-state`。

会话键从持久项目域、Session、用途和 Provider/远端模型生成有界摘要。
它不包含原始路径、正文或密钥，不使用每次变化的 Run ID；
重试、同会话多轮请求和 Journal 恢复保持稳定。
对话、压缩和 Historian 各层分别隔离。
没有显式会话身份的独立调用和知识维护不猜测身份，不发送会话键。
直接 Rust 模型调用可使用 `with_prompt_cache` 设置兼容策略。

状态栏显示最近请求的“缓存 读取/总输入 · 写 写入”。`—` 表示供应商未报告，
不是零命中。请求记录的 `usage` 保存总输入、输出、缓存读取和写入，
随 Journal 恢复；Run 总输入包含缓存，不重复计算缓存分项。
重复 SSE 用量帧按同一次请求的绝对快照替换，不累加两次。
支持标准 `prompt_tokens_details.cached_tokens`、DeepSeek 的
`prompt_cache_hit_tokens`、Kimi 的顶层 `cached_tokens`，以及详情中的
`cache_write_tokens`。不记录原始响应或缓存键，只有固定诊断标签和用量。

`dist` 的 DeepSeek 示例仅启用用量帧，不强发 OpenAI 专属缓存键；
DeepSeek 透明前缀缓存仍由服务端决定。
发送标记不等于命中：最小前缀、容量、保留期和实际 token 由供应商决定。
默认上下文使用物化基线和增量，实时运行环境放在尾部；
普通轮次追加消息，必要时集中重建前缀，详见[上下文指南](../agent/CONTEXT.md)。
不会冻结实时权限或删除原文来伪造稳定前缀。
不启动缓存预热、保活或其他额外付费请求。

## 超时、配额与重试

Chat Completions 与 Responses 每次 HTTP 请求（含重试）均使用独立 UUID 的
`X-Client-Request-Id`，与稳定会话路由头分别生成。响应诊断仅接受有界白名单：
`x-request-id` 为至多128字符的 ASCII 字母、数字或 `-_.` 标识；
`Retry-After` 为至多86400秒的十进制秒数；`x-ratelimit-*` 的额度数值为
非负 u64，reset 时长至多24小时。非法值忽略，原始头值沿用日志保护边界；
这些诊断字段保持现有重试策略，重试所用 `Retry-After` 规则仍见下文。

每项超时可省略使用默认值，也可显式null无限等待：

| 字段 | 默认毫秒 | 作用 |
|---|---:|---|
| connect_ms | 30000 | DNS/TCP/TLS建连 |
| response_headers_ms | 180000 | 请求开始至响应头，包含建连 |
| read_idle_ms | 180000 | 响应头后等待下一个数据块，逐块重置 |

没有HTTP总时限，本地消费时间不算读取空闲；不限时仍可主动取消。0、负数、小数和不可表示时限会被拒绝

max_concurrent默认4，约束同一Provider所有模型的实际生成尝试。max_per_model仍是单模型调度/宿主上限，不能替代Provider共享配额

retry 默认 max_attempts=1，即重试 0 次。次数包含首次，支持 `u64` 可表示的
正整数，`null` 表示无限。rules 内同名字段省略时继承默认策略，显式 `null`
表示无限。默认候选状态为429/502/503/504，可显式配置408/429/500/502/503/504中的状态。
可选 rules 按 HTTP 状态、结构化供应商 code 和 message 正则进行 AND 匹配，
依次首条命中，未命中沿用默认策略；HTTP 401/403 与本地配置/参数/权限/协议/
取消/回收错误保持硬边界。规则允许显式选择400–599中的其他状态，配置与例子见
[Provider重试规则](PROVIDER_RETRY.md)。transport_errors 显式开启后才允许
首事件前的 ModelTransport 失败重试，本地配置触发的 ModelTimeout 单独处理。
无限重试沿用任务预算和取消边界。

第 n 次失败后的基准延迟为 `min(initial_delay_ms × 2^min(n-1,16), max_delay_ms)`，再加 `0..=基准/4` 毫秒时钟抖动，最终仍截到 `max_delay_ms`。合法 Retry-After 秒数或 HTTP 日期优先，直接截到最大延迟且不加抖动；0 和已过期日期表示立即重试，无效值回退指数策略

每次尝试使用独立受管子作用域。完成或取消时先触发该次观察者的停止 token，排空执行并关闭 Scope，然后释放 Provider 并发许可；清理失败不会重试。退避不持许可，等待配额、执行与退避均可取消。执行中的取消等待该次调用协作收尾，不是强行丢弃仍有副作用的 future

**发布任何模型事件后不自动重试**，包括文本、工具调用、用量或Finished。中途断流明确失败，不拼接第二次回答，不重复执行工具。即使响应尚未发布，也不能保证远端未处理/未计费；自动重试不承诺远端恰好一次

## 加载新的Adapter

组件清单使用明确目标：

```json
{
  "name": "custom-api",
  "backend": "lua",
  "path": "adapter.lua",
  "target": {"kind": "adapter", "api_type": "custom-chat", "version": 2},
  "requires": []
}
```

放入配置components后，宿主先装配Adapter，再校验和装配Provider，最后启动agent。无界面运行不依赖TUI。原生模块使用backend=native以及动态库路径，不传递Rust ABI

运行中也可先`/component load Adapter清单.json`，再`/provider load Provider.json`；后一个文件是上例providers数组中的单个对象，没有额外根包装。新增 Provider 不会覆盖同名配置或自动切换 agent；随后用`/model Provider/Model`选择。
运行时直接值登记到共享脱敏表，环境与命令值在真实请求获取成功后登记；
日志出口使用同一脱敏表，源配置中的直接值由用户自行提供。

`/component reload 名称`替换Adapter，`/component unload 名称`退役。候选Adapter先在短作用域中验证describe/open和现有模型的参数/客户端契约，成功后才撤下旧实现；预验证不发起模型生成。已开始请求受原代次租约监管，不跨代次重试或重放。卸载后原模型不可调用，不偷偷切到其他实现

Provider模型不允许被完整Model目标覆盖，防止绕过Provider策略；独立的完整Model组件仍可用于不属于Provider的本地能力

## Adapter公共契约

API type名称编码为`api.adapter_<UTF-8十六进制>/v<主版本>`，契约构造器见`magumu_orchestration::components::adapter::contract`。宿主加载组件时预先声明契约，Lua可用ctx:describe发现，无须逐模型编写语言绑定

Provider/Model 设置的唯一声明位于 `model/src/settings/`，中立模型服务与 HTTP
实现由 `magumu_model` 拥有。应用 Adapter、Observer 和业务 wire 投影位于
`orchestration/src/components/`、`orchestration/src/model_bridge/` 和 `src/protocol/`，
下述既有 `api.*` / `agent.*` 身份保持原合同。

- describe() → 结构化Descriptor，包含capabilities及options/parameters两份标准Schema。
  Schema使用Draft-07，根必须是type=object且additionalProperties=false。
  配置段与字段必须有description；默认值和示例通过同一套配置门禁。
  capabilities包含input（当前统一消息需要text）、tools布尔值、
  token_count（Conservative或Exact）和authentication鉴权方式数组。
   不支持工具的Adapter会拒绝工具请求；没有鉴权能力时须省略api_key_env与api_key

内置Chat Completions的Schema直接进入应用导出包。
外置Adapter可在代码旁的配置发布物中提供adapter_options_schema和
model_parameters_schema，让离线JSONLS也能查看专属字段。
两者必须成对提供，并与实际describe结果完全一致；发布前预检拒绝不一致的候选。
详见[配置注册与导出](CONFIGURATION.md)
- open(OpenRequest) → `Result<api.model_client/v6对象, Error>`：
   请求为OpenRequest v4，含ProviderConfig v4和model字段；仅创建受管客户端，
   凭据获取留到真实HTTP发送
- 客户端generate(ModelRequest, observer) → `Result<(), Error>`，保留业务错误分支及完整字段
- 客户端tokens(TokenInput) → u64：输入为Text、Messages或Tools；不能计算时使用保守估算，不伪称精确tokenizer
- observer的push(ModelEvent) → `Result<(), Error>`发布事件，cancelled()等待取消；admit_retry()为额外尝试执行用途侧费用准入，保持非事件控制能力。请求结束必须释放事件发送权，不依赖Lua GC

以上均省略桥接层composition_compat::Result。固定类型直接传Record/Variant，开放Schema/参数使用Data。内置Adapter与Adapter目标协议major为8；Provider按发布服务解析，用户文件没有版本字段。原生模块使用MessagePack ABI v2；详见[Agent协议](../agent/PROTOCOL.md)和[原生wire](../compat-native/WIRE.md)

ModelEvent包含Text、Call、Usage、UsageDetails、End和Finished；Usage保留给已有模型实现，UsageDetails是带缓存分项的绝对快照。API type负责转换供应商协议，Provider层只消费统一事件与结构化错误。HTTP可重试错误用ModelHttp携带status/code/message/retry_after_ms，传输错误使用ModelTransport携带phase，超时用ModelTimeout携带阶段与毫秒值。普通Model或Protocol错误不会因transport_errors开启而误重试

凭据仅向获授Provider配置的Adapter开放，不进入公开目录或日志。Adapter属于受信组件；进程内原生模块不是恶意代码沙箱，Lua仅拥有requires明确授予的服务目录，不借调用者私有目录扩大能力

原始Adapter工厂只供可信宿主装配Provider，不能通过普通模块的requires授予，避免把任意环境变量密钥和任意端点的组合能力泄露给扩展。api命名空间也不能用通用service目标替换；必须使用adapter目标，经过工厂和模型预验证

## 验证

`cargo test -p magumu_model` 用于模型领域测试；
`cargo test -p magumu_orchestration --test providers --test adapter_lua` 覆盖应用桥的
重试边界、配额、参数、模型切换预算、Lua 单 Adapter 多 Provider 和严格配置。
`python3 app/tests/pty_components.py` 在固定 app 启动后编译未知原生 API type，
覆盖加载 Provider、执行任务、替换及坏 Schema 拒绝，并检查宿主哈希与 Run 重放边界。
这些命令是验证入口，所有网络测试使用本地回环服务。
