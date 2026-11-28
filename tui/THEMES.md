# 主题与终端颜色

默认主题为 Catppuccin Mocha。内置 `latte`、`frappe`、`macchiato`、`mocha` 四个 flavor，`legacy` 保留原应用配色，`provider` 跟随独立主题组件；没有扩展提供者时使用内置 Mocha 提供者

## 交互入口

```text
/theme list
/theme select latte
/theme select provider
/theme reload
/theme snapshot
/theme group diagnostic.error
```

命令与物理快捷键共用现有命令目录、Action 派发和窗口目标复核。主题切换不创建模型任务，也不改草稿或对话原文。`snapshot` 显示当前主题、revision、能力模式、最后有效提供者与错误；`group` 显示赋值来源以及声明所有者/用途。无赋值组继承父级样式，诊断按组去重，不逐帧追加日志

## 宿主配置入口

宿主通过 `DesktopSession::appearance()` 取得可信原生入口，并调用
`Appearance::configure(expected_revision, ThemeSettings)`。配置和命令汇入同一个权威；配置成功后不会另建一份主题状态

应用严格配置的 `theme` 字段采用以下结构，经具名展示装配调用该入口：

```json
{
  "theme": "mocha",
  "color_mode": "truecolor",
  "overrides": {
    "palette": {"red": "#f38ba8"},
    "groups": {
      "markdown.heading": {"kind": "link", "group": "ui.title"},
      "diagnostic.error": {
        "kind": "style",
        "foreground": "red",
        "add": ["bold", "underline"]
      }
    }
  }
}
```

将上面的对象放入根配置的 `"theme": {...}`。`app/config.example.json`提供Mocha推荐配置；省略根字段时跟随provider，默认provider仍为Mocha。主题库不自行读取用户文件或扫描工作区

省略字段默认 `theme=provider`、`color_mode=auto`、空 overrides。根Config拒绝未知字段、未知主题、未知颜色模式、不可空字段的null、重复配置字段和palette/groups内的重复键；颜色、缺失链接、循环链接和效果add/remove冲突由Appearance完整编译后拒绝。启动失败不发送模型请求。全局/可信项目分层中，同名group的assignment整体替换，来源按该assignment记录；CLI来源查询不输出配置值、指令正文或密钥

配置在启动时应用；`/theme reload`只重新读取当前provider，保留启动配置中的overrides，不重新读配置文件。选择、重载或提供者更新失败时保留最后有效画面；`snapshot`显示最近尝试错误。修改磁盘主题配置后重启生效

合成顺序为提供者或选中内置主题 → 用户 palette 覆盖 → 用户 group 覆盖 → 窗口视觉状态。相同 group 的 assignment 整体替换，不把 Link 与 Style 隐式混合；合成完成后统一校验所有链接。任何失败保留旧设置和旧有效画面，旧 revision 通过 `RevisionConflict` 拒绝覆盖

## 提供者与能力边界

- `ui.highlights/v2`：组件声明 `name/purpose`，退役只撤销自己的声明，不删除主题赋值
- `ui.theme/v2`：只读有效 Theme 与 revision
- `ui.theme_control/v2`：可信宿主原生兼容替换；仍应用同一份用户 overrides
- `ui.theme_control/v3`：可信主题管理能力，`list/select/configure/reload/snapshot` 直接收发结构化 ComponentValue。变更方法返回业务 `Result<u64, ThemeFailure>`，区分 RevisionConflict、UnknownTheme、InvalidTheme、Provider；外层桥接错误仍使用 composition_compat::Result
- `ui.theme_provider/v2.snapshot()`：返回 Theme，身份更新或显式 reload 时读取；不会逐键/逐帧轮询
- `ui.theme_provider/v3`：`revision()` 返回轻量 revision，`snapshot()` 返回 `ProviderSnapshot { revision, theme }`。受管监视任务每100ms检查 revision，只有变化时读取全量主题；同时存在两代接口时优先 v3

v3 提供者每次原子更新整份快照后必须递增 revision。编译前后同时复核提供者身份、revision、独立请求令牌和主题 CAS；同代坏候选按尝试过的 revision 负缓存。独立令牌也保护无内部 revision 的 v2，重叠 reload 的旧快照不能覆盖新结果。快照分别公开最后有效来源和最近尝试来源，错误不冒充已生效状态。卸载保留最后有效主题，已经存在的默认 v2 不会暗中覆盖刚卸载的 v3；显式 `reload` 或 `select provider` 可重新选择当前有效提供者

管理能力只授予宿主和明确可信的扩展。现有应用清单按 `ui.theme_control` 接口族限制普通组件，不因 v2/v3 名称升级自动授予控制能力；宿主新装配仍须保持这一边界

内容的 Document/Surface/Markdown 只携带语义组。外部 `DocumentStyle.foreground/background` 的任何非空值均拒绝；保留的空字段不授予颜色能力。`add` 旧效果位仅转为 `text.*` 组，`remove` 非零拒绝。宿主原生旧颜色适配转换为语义用途组，不再发布 `legacy.fg.*` / `legacy.bg.*` 颜色命名组

## 颜色能力

`color_mode` 接受 `auto`、`truecolor`、`256`、`16`、`mono`，显式设置优先于环境探测：

- `auto`：`NO_COLOR` 存在或 `TERM=dumb` 使用 mono；`COLORTERM=truecolor/24bit` 使用 truecolor；`TERM` 包含 `256color` 使用256色；其余使用16色。不推断终端背景亮暗
- truecolor 保留官方 RGB；256色以 RGB 欧氏距离映射到标准 xterm256 调色板；16色映射到标准 ANSI16 近似，实际色值由终端调色板决定
- mono 去掉前景、背景和下划线颜色，保留效果；选中使用反显，错误和焦点仍有粗体/下划线，原有选中箭头和状态文字保留

降色与焦点状态仅参与 paint，不改变文本、Markdown、Tree-sitter、Buffer/tree revision 或几何缓存键。共享 Buffer 在各 Window 中可分别呈现 focused/unfocused 选中和边框

## 语义组与来源

顶栏ui.topbar、底栏ui.statusbar和模式块ui.mode覆盖整个矩形，使用mantle、
surface0与lavender；ui.backdrop指定轻遮罩的混合目标，保留原背景及正文。
共享分割线使用ui.border.unfocused；平铺面板默认无四周边框，详情浮窗可自选
border/title/backdrop。最高dim浮窗下的画面只暗化一次，关闭即恢复原单元格；
Completion保持无遮罩。真彩色前景以六分之一权重向主题目标混合，保留色差；
256/16色和mono保留前景，仅撤下粗体强调。遮罩始终移除DIM，避免依赖终端
对DIM强度的解释；modal与backdrop独立，窗口标题仅显示语义名称

上下文条只消费Ui.context_status显示插口中的冻结用量；尚未接入时显示
“上下文未知”，不会从历史字符数构造精确分量。上游须提供agent、revision、
source计数口径、used/capacity与互斥parts；切换agent后过滤另一agent的用量。
细条使用垂直居中的▬，┄表示尚可使用的输入余量；整条宽度对应扣除输出预留
和安全余量后的input_budget。已用区按输入分量着色，条内左侧标注使用率，
右侧标注剩余token与百分比；窄窗口只保留余量百分比。超预算显示超出量，
余量固定为零；硬窗口和输出预留在检视详情中展示。条外不再重复已用/剩余
读数；左侧百分比与轨道之间、轨道与右侧余量之间各留一个空格。
分项图例只在上下文检视详情中显示。
缓存命中以供应商缓存读取量除以总输入，显示百分比；缺失指标显示未知。
窄窗口把供应商缓存事实放到模式行，
宽窗口置于色条前；底部模式行不显示重复的上下文读数

内置主题包含 ui.text/surface/muted/accent/title、ui.border.focused/unfocused、ui.selected.focused/unfocused；diagnostic.error/warning/info/success；diff.add/delete/context/header；Markdown、syntax 捕获与工具状态组

图表预声明 `diagram.text/border/edge/label/surface/source/error`。内置四flavor及legacy为正文、源码、错误组都赋值；图布局属于独立renderer

四 flavor 的26色逐项来自官方 [palette v1.8.0](https://github.com/catppuccin/palette/tree/v1.8.0)，2026-11-22 核对。原始色表和 MIT 许可保存在 `themes/catppuccin/palette.json` 与 `themes/catppuccin/LICENSE`。应用的语义用途映射不是官方色表的一部分；选中背景直接使用 surface2/surface0，不把混色伪称官方色值

## 验证

```sh
cargo test -p magumu_tui --test theme_palette
cargo test -p magumu_tui --test theme_settings
cargo test -p magumu_tui --test theme_runtime
cargo test -p magumu_tui --test semantic_content
python3 app/tests/pty_presentation.py
```

TestBackend覆盖完整104色、能力降级、严格配置、共享窗口焦点、命令/结构化管理、动态revision、坏链接、声明来源、卸载和仅paint计数。应用PTY使用本地HTTP的真实agent回复，核对配置覆盖颜色、换主题后实际VT颜色、源码/成图/错误回退、固定宿主动态renderer及无模型重放；构建与运行方法见应用README
