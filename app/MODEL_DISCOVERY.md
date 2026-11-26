# 模型列表发现

发现只读取供应商公开的模型 ID，结果是「待配置候选」，不会自动创建、替换或卸载运行模型。列表没有上下文容量、最大输出或价格时，这些信息保持未知；需要显式绑定目录元数据或手填完整预算后，才能创建正式模型配置

## 配置

在 Provider 上显式声明完整列表地址，不从生成 endpoint 替换路径：

```json
{
  "name": "proxy",
  "adapter": "openai-chat-completions",
  "endpoint": "https://proxy.example/v1/chat/completions",
  "api_key_env": "PROXY_API_KEY",
  "discovery": {
    "endpoint": "https://proxy.example/v1/models",
    "max_bytes": 2097152,
    "max_entries": 10000,
    "max_pages": 100
  },
  "models": []
}
```

这是 Provider 片段，需放在严格 version2 应用配置的 providers 中。启用 discovery 的 Provider 可以暂时没有正式模型。discovery 省略或 null 表示不启用；声明对象时 endpoint 必填，三个限额可以省略。实际约束与中文参考由同一 Schema 生成

Provider 所选 Adapter 必须显式导出可选发现能力。内置 Chat Completions 提供 OpenAI models codec；其他 API type 只有在自己的组件声明同一发现协议并提供实现后才可使用。宿主不根据域名、地址或 API 名称猜测支持情况

## 命令

```sh
# 离线查看本地缓存，不联网
next-agents models list --provider proxy --config config.json

# 用户显式刷新才联网；可以省略 --provider 遍历已启用发现的 Provider
next-agents models discover --provider proxy --config config.json

# 测试或显式隔离缓存位置
next-agents models list --provider proxy --config config.json --cache /tmp/models
```

TUI 中使用 `/models` 或 `/models list [provider]` 只读本地快照，使用 `/models discover [provider]` 显式刷新。参数补全使用本地 Provider 声明，不因按键访问网络。命令显示候选状态、来源摘要和最近完整成功时间，不把候选放入当前可用模型列表

默认缓存位于平台应用 cache 目录的 model-discovery 子目录。启动只检查本地缓存；从磁盘加载的快照标记为旧缓存。刷新失败保留旧快照，不自动卸载远端列表中缺失的活跃模型；再次成功刷新才原子替换相同来源的缓存

## 请求与安全边界

- 使用当前 Provider 的凭据环境变量引用、连接/响应头/读取空闲时限、共享并发槽和有界重试；不会发生成请求
- 401 等认证错误保留原错误，不尝试其他模型或 Provider；429 的 Retry-After 支持秒数及 HTTP 日期，并受 Provider 退避上限约束
- OpenAI codec 接受 data 中的 id；重复 ID 按首次出现去重，但重复条目仍消耗原始条目配额
- 分页支持 next_page 的同源链接，或 has_more 与 last_id/最后一项 ID 的 after 游标；循环、缺少游标和超限均整体失败，不缓存半份结果
- 所有页合计限制字节、原始条目和页数。硬上限分别为 16MiB、100000 条、1000 页；单 ID 最多 256 字节且不能含控制字符
- 默认拒绝所有重定向及跨源分页，在建立目标连接前拒绝，因此不会向其他源携带 Authorization。不同 scheme、host 或 port 都属于不同源
- 不打印响应错误正文、敏感 URL 或任意响应头；缓存用来源摘要代替完整 URL，不保存密钥。更改发现地址、Adapter 主版本或凭据引用后使用不同缓存来源

缓存和组件调用是合作式受管边界，不是针对恶意进程内代码的操作系统沙箱
