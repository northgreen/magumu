# 界面语言

magumu 的界面语言默认是中文，支持 `zh-CN` 与 `en-US`

在输入框提交 `/language en-US` 或 `/language zh-CN` 切换，
`/language` 查询当前语言及资源修订。切换更新当前进程的显示快照与后续交互请求的语言槽位，
启动默认值由严格字段校验的无版本 JSONC 用户配置决定：

```json
{
  "localization": {
    "language": "en-US",
    "resources": []
  }
}
```

这是配置片段；完整显式配置仍须声明 `roles` 与 `providers`。
语言字段只接受上述两个标识，未知字段、非法语言和空值会被拒绝

## 显示范围

内置命令候选说明、候选操作页脚、命令面板、默认窗口标题、顶底栏、
which-key 的标题/分组/页脚、键位目录的搜索/状态/来源/作用域/覆盖说明、
默认模型通知、授权查询、上下文检视概览和预设目录通知使用稳定消息 ID

按键匹配继续使用同一真实有效树，命令名、参数语法、动作 ID、作用域身份、
原始键位导出和工具目标保持原样。which-key 默认开启、延迟 400ms，
右下角浮层保留边框、原背景与输入焦点，`/which-key off` 关闭提示

模型 system、工具定义与返回正文、历史、角色提示词、预设模板正文和元数据、
Schema 中文说明、原始错误诊断保持原文。外部编辑器的错误外壳可翻译，
`Cancelled`、`Exit`、`InvalidUtf8`、`Restore` 等失败身份及原始诊断仍保留。
程序客户端可通过 `DesktopSession::editor_failure` 读取最近失败

切语言保留稳定历史投影、工具卡、Markdown 与代码高亮缓存。
含译文的界面块可以重新计算几何，正文沿用已有缓存与阅读锚点。
已经打开的静态检视页是当次语言与业务修订的冻结快照，重新提交命令更新

## 用户资源覆盖

资源必须显式列在配置中，路径相对声明该资源的配置文件解析：

```json
{
  "localization": {
    "language": "en-US",
    "resources": [
      {"namespace": "ui", "language": "en-US", "path": "english.ftl"}
    ]
  }
}
```

例如 `english.ftl`：

```ftl
language-selected = Locale selected: { $language }
```

覆盖使用 Fluent 资源，参数以拥有型数据传入。普通组件只能登记自己的命名空间，
`ui` 属于宿主；覆盖权来自明确配置。每个消息 ID 都必须有可显示的中文 value，
英文缺译或只有 attributes 时回退到中文 value。坏资源与缺中文基线的候选
在发布前失败，已发布资源保持原样；资源及语言控制沿用 core 权限与发布屏障

## 本地验证

当前运行验证平台为 Linux，脚本使用临时 HOME、私有文件和回环 HTTP，
使用冻结后的同一宿主运行 PTY，避免共享 target 被其他工作区重建覆盖：

```sh
cargo test -p magumu_i18n -p magumu_tui
cargo test -p magumu --test localization_config --test localization_sources
MAGUMU_BIN=/固定副本/magumu python3 app/tests/pty_localization.py
MAGUMU_BIN=/固定副本/magumu python3 app/tests/pty_locale_interaction.py
```

`localization_requests` 经真实 Actor 冻结、受管模型组件和回环 HTTP，
比较切语言前后的稳定 system、工具、历史和显式 thinking。
宿主上下文装饰器将有效语言写入请求尾部 runtime 数据；headless采用启动配置。
`localization_cache` 以 12,000 行代码历史计量正文投影、解析及高亮的零增量
