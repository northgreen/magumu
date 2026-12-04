# Provider 重试规则（2026）

重试只包围 Provider 的单次模型请求，首次向消费者发布任意模型事件后即冻结。
工具调用、工具结果和整个 Run 保持原执行次数。默认总尝试数为 1，即重试 0 次。
远端可能在返回错误前已处理或计费；自动重试没有远端恰好一次保证。

`retry.max_attempts` 支持正整数和 `null`。正整数包含首次请求，
采用 `u64` 可表示范围；省略默认 1，`null` 表示持续尝试。
0、负数和小数在配置检查阶段拒绝。

## 配置

以下是单个 Provider 的 `retry` 字段，可放入现有无版本 JSONC 用户配置：

```json
{
  "max_attempts": 1,
  "initial_delay_ms": 500,
  "max_delay_ms": 10000,
  "statuses": [429, 502, 503, 504],
  "transport_errors": false,
  "rules": [
    {
      "id": "temporary-overload",
      "http_status": [409, 503],
      "code": ["overloaded", "busy"],
      "message_regex": "(?i)try again|temporar",
      "max_attempts": 3,
      "initial_delay_ms": 1000
    },
    {
      "id": "quota-stop",
      "code": ["insufficient_quota"],
      "max_attempts": 1
    },
    {
      "id": "message-only",
      "message_regex": "(?i)capacity exhausted",
      "max_attempts": 2
    }
  ]
}
```

`temporary-overload` 同时要求状态、供应商 code、message 正则命中。
总尝试数 3 代表首次加最多 2 次重试；省略的最大延迟继承默认策略。
`quota-stop` 是仅 code 条件；命中时立即返回本次错误。
`message-only` 只检查受限错误消息，HTTP 401/403 仍受硬边界约束。

规则按数组顺序逐条匹配，首条命中即决定次数和退避；规则内部条件按 AND。
状态集合和 code 集合各自采用成员匹配。每次失败重新选择规则，次数始终使用
本次 Provider 请求从首次开始的累计尝试数，次数上限由当前生效策略决定。
未命中沿用默认的 `max_attempts/statuses/transport_errors`。

规则的 `max_attempts` 省略时继承 Provider 默认策略；显式 `null` 表示无限，
正整数指定总尝试上限。编辑器保留该三态语义，省略字段的补全沿用继承。

| 字段 | 约束 |
|---|---|
| rules | 最多 32 条，默认空数组 |
| id | 唯一，1–64 字节，ASCII 字母、数字、下划线、短横线 |
| http_status | 可省略/null；非空数组，最多 200 项，400–599 排除 401/403 |
| code | 可省略/null；非空数组，最多 32 项，每项 1–128 字节 |
| message_regex | 可省略/null；1–1024 UTF-8 字节，Rust regex 语法 |
| max_attempts | 省略继承默认；null 无限；正整数包含首次 |
| initial_delay_ms | 可省略/null 继承默认；正整数毫秒 |
| max_delay_ms | 可省略/null 继承默认；正整数毫秒，上限 3600000 |

每条规则至少设置一个非空条件。code 只接受 ASCII 字母、数字、下划线、短横线、
点和冒号。生效后的初始延迟须小于或等于最大延迟。
默认 `statuses` 仍限定为 408/429/500/502/503/504；扩展状态通过规则显式声明。
未知字段、重复规则 ID、非法次数或正则在配置检查和装配阶段返回 Configuration。
正则的嵌套深度最多 32，编译与 DFA 缓存分别限制为 256 KiB，运行期复用编译结果。

## 错误与脱敏

内置 HTTP Adapter 最多读取 8192 字节错误响应，只解析完整且低于上限的 JSON。
供应商 code 只来自 `error.code` 的合法字符串；数值、null、容器、超长值、
重复 code 字段及文字中的伪 code 均无结构化身份。
消息只提取 `error.message` 或顶层 `message`，隐藏当前凭据，移除控制字符并
限制为 2048 字符；非 JSON、截断和超大响应使用固定说明。

`Error::ModelHttp` 保留 `status/code/message/retry_after_ms`。
业务 UI 和 Journal 保存上述受限可行动字段；HTTP Debug 隐藏 code 和 message。
`RetryFailure` 只投影稳定 kind、真实状态、合法 code、有界私有消息、传输阶段和
已发布标记；Debug 隐藏消息及 code。诊断日志只记录规则 ID、次数、状态、
固定错误类别和延迟，保留首错分类与每次失败分类，省略 URL、头值和响应正文。

每次实际尝试均记录分类日志。请求终态的 `ProviderExhausted.failures`
最多保留 10 个分类采样，保留首末失败和足以阻止超时转移的历史分类。
总尝试次数以日志的 `attempt` 为准，采样数量与重试次数上限分别计算。

HTTP 401/403、本地配置/参数、权限、取消、协议、超时和清理错误均禁止重试。
普通 Model 字符串错误也无重试资格。`transport_errors` 仅控制 ModelTransport。
正文、工具、usage、End/Finished，以及下游拒绝的 push 都冻结重放边界。

## 取消、共享配额和费用

每次 attempt 沿用同一个受管调用上下文与 Adapter 代次。
本次观察等待停止、调用排空及 attempt Scope 关闭后，才归还 Provider 许可。
退避期间释放许可，同 Provider 的其他模型可以继续请求。
排队、执行、退避和额外费用准入均观察取消，清理错误保留显式失败。

合法 Retry-After 秒数或 HTTP 日期优先，0 表示立即；直接截到生效最大延迟，
省略抖动。其他情况按指数退避加至多基准四分之一的时钟抖动，并夹紧到上限。

前台 summary/historian 的候选 fallback 与同模型重试分别计数，候选列表维持
原上限，每个候选使用其 Provider 的生效重试次数策略。后台维护首次费用由
Runner 持久预留，每次 Provider
额外尝试通过同一个 core 观察者的 `admit_retry()` 再次调用共享 SQLite 费用准入。
超额返回 Knowledge(Budget)，HTTP 请求尚未发出；成功的额外预留计入 Publication
的 token/微货币回执。失败或取消后的预留沿用原合同保留，避免跨进程超卖。
独立 embedding/rerank 继续使用各自既有的逐请求准入路径。

无限次数继续遵守取消、退避、权限和费用准入。任务预算耗尽会在发出下一次
HTTP 前返回明确错误；退避和执行过程保持可取消。

## Schema 与协议

`magumu config schema` 从同一 RetryRule/RetryPolicy 类型生成说明、默认值与示例。
领域声明位于 `model/src/settings/`，应用合同投影由 `orchestration` 桥承接。
JSONLS 提供规则字段补全、中文悬浮、类型与范围诊断。
Rust 正则有效性和跨字段退避关系由 `magumu config check --config 文件.json`
及实际装配校验，编辑器的静态范围检查仅覆盖可表达的 Schema 约束。

RetryPolicy DTO 为 v4，RetryRule DTO 为 v2，分别承载可空次数和规则三态。
其他接口版本见[结构化组件协议](../agent/PROTOCOL.md)。
已有外部原生/Lua 发布物须按当前公开契约同步重建；旧指纹在调用前被拒绝。
用户配置采用无版本 JSONC，支持行块注释和尾随逗号，严格拒绝嵌套重复键与
未知字段；省略 rules 使用空规则表，旧开发格式按未知字段拒绝。

## 本地验收

```sh
cargo test -p magumu_model
cargo test -p magumu_orchestration --test providers --test knowledge_wiring
cargo test -p magumu_orchestration --test http_errors --test summary_routing
node app/tests/provider_retry_jsonls.mjs target/debug/magumu
python3 app/tests/pty_model_error.py
```

网络验收只使用临时配置与回环 HTTP。测试核对真实请求次数、AND 排除、首条命中、
默认耗尽、Retry-After、跨模型配额、退避取消、首事件后断流、工具副作用一次、
逐次费用准入、受限错误正文和最终端点归零。
