# 新增 Provider 或 Adapter

读者：准备接入新供应商、增加模型，或实现新的模型协议 Adapter 的人。
前置：[Provider 指南](../app/PROVIDERS.md)、[ARCHITECTURE](../overview/ARCHITECTURE.md)、
`orchestration/src/components/adapter.rs`、`model/AGENTS.md`。

## 1. 先判断范围

| 目标 | 需要做的事 |
|---|---|
| 已有 Adapter 支持的新供应商 | 只写 Provider/Model 配置，不写代码 |
| 新协议或新事件映射 | 实现 Adapter 组件，声明 `api.adapter_<hex>/v<major>`（内置为 v8） |
| 新模型目录发现 | 配置 discovery，或实现模型目录组件 |

多数接入只需要配置。先确认内置 `openai-chat-completions` 或
`openai-responses` 能表达目标协议。

## 2. 只加 Provider

```json
{
  "providers": [{
    "name": "primary",
    "adapter": "openai-chat-completions",
    "endpoint": "https://provider.example/v1/chat/completions",
    "api_key_env": "PRIMARY_API_KEY",
    "max_concurrent": 4,
    "timeouts": {
      "connect_ms": 30000,
      "response_headers_ms": 180000,
      "read_idle_ms": null
    },
    "retry": {
      "max_attempts": 3,
      "initial_delay_ms": 500,
      "max_delay_ms": 10000,
      "statuses": [429, 502, 503, 504],
      "transport_errors": false
    },
    "options": {},
    "models": [{
      "name": "fast",
      "model": "remote-model-id",
      "context_length": 131072,
      "max_output_tokens": 8192,
      "parameters": {"temperature": 0.7}
    }]
  }]
}
```

步骤：

1. 选择 Adapter 名称；Provider 按实际发布名称解析 major，同名多 major 会报歧义。
2. 配置端点和凭据：`api_key_env`、直接 `api_key`、可信 argv 三选一。
3. 声明模型身份、上下文、输出预算和参数；参数由 Adapter 的 Schema 校验。
4. 用 `magumu models list`、`magumu models discover --provider NAME` 检查目录。
5. 启动后用 `/model primary/fast` 选择。

新增 Provider 不会覆盖同名配置或自动切换 agent。

## 3. 实现 Adapter

应用 Adapter 合同与 wire 投影归 `magumu_orchestration`；中立模型服务和 HTTP
实现归 `magumu_model`，设置唯一声明位于 `model/src/settings/`。
下表描述现有应用 Adapter 合同，`api.*` 身份保持原样。

Adapter 是可信组件，接口为 `api.adapter_<UTF-8 hex>/v<major>`；内置 Adapter 使用 v8。需要实现：

| 方法 | 责任 |
|---|---|
| `describe()` | 返回 `Descriptor`，不访问网络 |
| `open(OpenRequest)` | 创建受管模型客户端；凭据留到首次真实 HTTP |
| `generate(ModelRequest, observer)` | 把供应商事件映射为统一 `ModelEvent` |
| `tokens(TokenInput)` | 返回精确或保守的 token 数 |

`Descriptor` 包含：

- `capabilities`：`input`（当前必须包含 text）、`tools`、`token_count`
  （`Conservative` 或 `Exact`）、`authentication`、可选 `thinking`。
- `options`：Provider `options` 的 Draft-07 Schema。
- `parameters`：Model `parameters` 的 Draft-07 Schema。

两份 Schema 的根必须是 `type=object` 且 `additionalProperties=false`，
每个字段带 `description`；默认值和示例走同一套配置门禁。外置 Adapter 可在
组件旁提供 `adapter_options_schema` 与 `model_parameters_schema`，
两者成对出现并与 `describe()` 完全一致。

事件映射：

- `Text`、`Call`、`Usage`、`UsageDetails`、`End`、`Finished`。
- 错误使用 `ModelHttp`（status/code/message/retry_after_ms）、
  `ModelTransport`（phase）、`ModelTimeout`（阶段与毫秒）。
- 发布任一模型事件后冻结重放；中途断流明确失败，不拼接第二次回答。
- 请求结束释放事件发送权，不依赖 GC。

## 4. 组件清单

```json
{
  "name": "custom-api",
  "backend": "lua",
  "path": "adapter.lua",
  "target": {"kind": "adapter", "api_type": "custom-chat", "version": 2},
  "requires": []
}
```

- `target.kind=adapter` 使用 Adapter 目标；`version` 是 Adapter 契约主版本，省略时取 8；原生模块用 `backend=native`。
- 宿主加载时预声明契约，Lua 可用 `ctx:describe` 发现。
- 原始 Adapter 工厂只供可信宿主装配 Provider；普通模块不能通过 `requires` 取得。
- 运行中加载用 `/component load`，再 `/provider load`；候选先验证
  `describe/open` 和现有模型契约，成功后才撤下旧实现。

## 5. 凭据与安全

- 凭据只向获授 Provider 配置的 Adapter 开放，不进入公开目录或日志。
- 日志和错误按最长优先脱敏；不要在 Adapter 内另建日志出口。
- Adapter 属于可信组件；进程内原生模块按可信代码处理。
- 不把任意环境变量和任意端点的组合暴露给普通扩展。

## 6. 测试

```sh
cargo test -p magumu_model
cargo test -p magumu_orchestration --test providers
cargo test -p magumu_orchestration --test adapter_lua
cargo test -p magumu_orchestration --test discovery_api_types
python3 app/tests/pty_components.py
```

覆盖：

- 重试边界、配额、参数 Schema、模型切换预算。
- Lua 单 Adapter 多 Provider、候选校验、坏 Schema 拒绝。
- 流式分片、UTF-8 边界、usage、工具调用、取消。
- 凭据回显脱敏与错误分类。

测试只连接本地回环服务；真实付费调用需要用户显式配置。

## 7. 同步文档

- Provider 字段与行为：[doc/app/PROVIDERS.md](../app/PROVIDERS.md)
- 模型目录：[doc/app/MODELS.md](../app/MODELS.md)、[MODEL_DISCOVERY](../app/MODEL_DISCOVERY.md)
- 提示词与缓存：[doc/app/MODEL_PROMPTS.md](../app/MODEL_PROMPTS.md)
- 新增配置字段：[ADD_CONFIG_FIELD](ADD_CONFIG_FIELD.md)
- 协议版本变化：[EVOLVE_PROTOCOL](EVOLVE_PROTOCOL.md)

## 8. 清单

- [ ] 已确认内置 Adapter 无法满足需求
- [ ] `describe`、`open`、`generate`、`tokens` 完整
- [ ] Descriptor 两份 Schema 严格且带说明
- [ ] 事件、错误、取消和重放语义正确
- [ ] 组件目标版本与契约主版本一致，清单与发布规格已更新
- [ ] 回环测试与 PTY 通过
- [ ] Provider 与模型文档已同步
