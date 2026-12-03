# 运行时提示词与模型层

交互请求由公共运行规范、模型专属规则、项目与角色规则共同组成
`orchestration/prompts/runtime.md` 是内嵌公共规范，所有交互角色共用
摘要、Historian 等后台生成沿用各自任务规则

## 当前请求的信息

`orchestration/prompts/runtime-context.md` 是统一内嵌数据模板，提供 UTC 日期、规范工作区、
工具描述使用指南、有效语言、真实远端模型 ID 和本次 Provider 名称槽位
具名 `RuntimePrompt` 按一次扫描渲染，槽位值以 JSON 字符串编码，花括号与控制符保留为字面数据

这些信息位于请求尾部 runtime 数据段。正常轮次的稳定 system 及 M0/M1 前缀沿用
已有冻结内容；模型、缓存域、预算、工具或稳定规则改变时由现有物化器重新冻结
只读上下文检视、正常请求与超时 failover 读取同一应用拥有的指令快照

日期在应用初始化时采集，格式为 `YYYY-MM-DD`，按 UTC 确定日期
同一应用中的请求、检视、跨日及项目指令重载均沿用启动日期，重启应用后重新采集
日期字段仍使用公开 `RuntimePrompt.time`，字段内容为日级日期文本

角色提示词修改先保存到当前配置，已经发布的系统提示词正文保持原值
手动重载项目指令成功后，当前角色提示词与项目指令共同形成新快照
重载失败保留已发布快照，在途请求继续使用其原有代次
已使用的模型目标也在重载发布前验证并冻结，模型文件错误使整批重载失败
普通请求直接复用已选模型层，磁盘修改在手动重载成功后进入现有目标快照
角色的权限、工具准入以及任务和邮件状态沿原有路径实时校验

语言来自有效 UI 语言快照，`/language` 的选择作用于之后准备的请求
headless 使用 `localization.language` 启动值，默认 `zh-CN`
已发送请求和原始历史保持原样

外部完整 Agent 通过相同 context/guidance 管线取得宿主指导与实时数据
其远端模型由外部后端管理，宿主将模型槽位明确标记为未知，Provider 槽位显示所选后端名称

## 自动模型模板

模板只按本次真实远端 `model` 字符串精确匹配。Provider 名称和本地别名均与文件名无关
选择优先级为：

1. 模型配置中的显式 `prompt_file`
2. 已批准项目根的 `.magumu/model-prompts/文件名`
3. 平台标准全局配置目录的 `model-prompts/文件名`
4. 编译内嵌的同名模板

全局目录沿用平台标准位置：Linux 为 `${XDG_CONFIG_HOME:-~/.config}/magumu`，
macOS 为 `~/Library/Application Support/magumu`，Windows 为 Roaming AppData 下的 `magumu`
项目信任来自宿主批准，其他工作树继续采用自身信任边界
每份文件采用常规 UTF-8，受 2MiB 读取上限和批准根规范路径检查约束
空文件、链接外逃与特殊文件分别返回明确来源错误

文件名由公开函数 `magumu_orchestration::runtime_prompt::model_filename` 生成：
小写 ASCII 字母、数字、`-`、`_` 保留，其他 UTF-8 字节采用大写十六进制百分号编码
大写字母采用编码以适配大小写折叠文件系统；Windows 保留设备名额外编码首字节
超长编码保留前 160 字符并追加完整 SHA-256，保证单段文件名在常见 255 字节上限内

例如：

| 远端 ID | 同名模板文件 |
|---|---|
| `gpt-4.1` | `gpt-4%2E1.md` |
| `org/model` | `org%2Fmodel.md` |
| `claude-sonnet-4-5` | `claude-sonnet-4-5.md` |

实际请求的 `RequestRecord.instructions.sources` 和上下文检视提供候选具体路径、
规范路径、读取状态与摘要，包括 missing、untrusted、shadowed、loaded 和 builtin
内置模板精确覆盖 `gpt-4.1`、`claude-sonnet-4-5`、`deepseek-reasoner`
未知模型使用公共运行规范，专属层留空

## 显式覆盖

在 Provider 的模型声明中设置：

```json
{
  "name": "coding",
  "model": "org/model",
  "context_length": 128000,
  "prompt_file": "model-prompts/team-coding.md"
}
```

这是模型配置片段。路径相对于声明该模型的配置文件，读取权限限制在该来源的批准根内
显式文件整层替换模型专属规则；公共规范、角色、项目指令和技能目录保持各自层级
文件缺失在启动来源校验时失败。省略或 `null` 均采用自动选择
用户配置采用无版本 JSONC，支持行块注释和尾随逗号；嵌套重复键、未知字段、
非法 null 与空路径在配置加载时拒绝。HTTP、ABI 与机器发布物保持严格 JSON

模型模板保持在稳定 system 中。正常时间推进保持启动日期，语言切换更新尾部数据，
切换模型或超时转移按实际目标重新选择模板并应用目标预算

接口使用 `agent.context/v6`、Projection v4 和 PromptInstructions v3
实现该接口的外置组件须同步 `guidance` 方法及对应 DTO 契约
模型声明的 `prompt_file` 使用 ModelConfig v4、Provider/OpenRequest v4，
Adapter 工厂为 v8，RegisterProvider 所在 Command 为 v8，Coordinator/Engine 为 v5
