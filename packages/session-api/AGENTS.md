# 中立会话合同

包名 `magumu_session_api`。本包拥有会话 DTO、消息、恢复状态、模型请求视图及公开错误
wire 的唯一声明。上下文计算归 `context`，Provider 协议及缓存参数归 `model`，
Run 准入、提交检查与持久确认归 `run-controller`。

`history`声明固定持久水位的来源目录、正文分片及提交回执；查询页面同时
受条数和字节约束。稳定来源沿用SourceRef，实时授权由受管宿主检查。
存储合同和加载原则见`doc/dev/agent/HISTORY.org`。

`ToolExecution.finished_ms`记录单项返回时间；`awaiting_batch`表示结果
等待整批排空及提交，`awaiting_resource`表示当前调用等待资源确认。
输出、错误和最终状态随批次事实提交，消费者按`state`识别提交阶段。

## 上下文物化

`ContextMaterialization` 使用 `agent.context_materialization/v3` 合同；
当前本地算法格式为 v4，由 `context` 判断派生投影的重建需求。
`runtime: Vec<RuntimeProjectionEntry>` 保存运行状态内容与请求位置，
状态变化追加，相同状态和重试复用；摘要发布、重建及重置收拢或重建派生记录。
普通历史追加保持已有记录位置。原始消息仍由会话保存。

合同承载记录和恢复数据；候选准备、宿主提交与真实发送具有各自生命周期。
运行状态文本作为模型输入数据，实时授权继续由宿主校验。
Provider 缓存选项与用量说明统一见 `doc/dev/app/PROVIDERS.org` 的 Prompt Cache 节。
