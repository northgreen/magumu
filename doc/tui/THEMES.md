# 主题与终端颜色

默认主题为宿主内置的 Catppuccin Frappe。官方 `theme-module` 激活后向宿主注册 `latte`、`mocha`、`macchiato` 与原应用配色 `legacy`；当前可用名称以注册表为准。保留名 `provider` 用于跟随独立主题提供者，其默认 v2 提供者也使用 Frappe。

## 交互入口

```text
/theme list
/theme select latte
/theme select provider
/theme reload
/theme snapshot
/theme group diagnostic.error
```

命令与物理快捷键共用命令目录、Action 派发和窗口目标复核。主题切换只更新画面样式，草稿、对话原文和模型任务保持原状态。`snapshot` 显示当前主题、revision、能力模式、最后有效提供者与来源错误；`group` 显示赋值来源以及声明所有者/用途。无赋值组继承父级样式，诊断按组去重。

## 宿主配置入口

命令面板使用 `command.surface` 与 `command.input`，运行反馈使用
`execution.feedback`。这些组沿 Appearance 的同一覆盖入口解析。
默认面板采用深色背景，以区分输入列、候选和底层内容。

宿主通过 `DesktopSession::appearance()` 取得可信原生入口，并调用 `Appearance::configure(expected_revision, ThemeSettings)`。配置与命令汇入同一个权威。

应用严格配置的 `theme` 字段采用以下结构，经具名展示装配调用该入口：

```json
{
  "theme": "frappe",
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

将上面的对象放入根配置的 `"theme": {...}`。`app/config.example.json` 使用 Frappe；省略根字段时同样使用 Frappe。用户文件由宿主配置层读取并装配到 Appearance。

省略字段默认 `theme=frappe`、`color_mode=auto`、空 overrides。应用配置为严格无版本 JSONC：主题名称接受1～128字节 ASCII 字母、数字及 `_.-`，实际可用性由运行时注册表校验。根 Config 拒绝未知字段、未知颜色模式、非法 null、重复配置字段和 palette/groups 内的重复键；palette 最多256项，groups 最多4096项。颜色、缺失链接、循环链接和效果 add/remove 冲突由 Appearance 完整编译后拒绝。启动配置失败在模型请求前返回。全局/可信项目分层中，同名 group 的 assignment 整体替换，来源按该 assignment 记录；CLI 来源查询仅展示来源元数据。

配置在启动时应用；`/theme reload` 重新编译当前命名主题，在 `provider` 模式下重新读取当前提供者。两种路径都保留 overrides 和颜色模式；磁盘配置变更在重启后生效。选择、重载或提供者更新失败时保留最后有效画面；`snapshot` 的来源错误字段记录提供者读取尝试诊断，命令失败通过命令结果反馈。

合成顺序为选中注册定义、宿主 Frappe 或 provider 快照 → 用户 palette 覆盖 → 用户 group 覆盖 → 窗口视觉状态。相同 group 的 assignment 整体替换；合成完成后统一校验所有链接。候选在计算池完整编译，提交时以 expected revision 做 CAS，并复核命名主题的注册 token。版本冲突返回 `RevisionConflict`，注册代次变化拒绝旧候选；失败保留旧设置和有效画面。

## 模块注册与退役

`theme_registry.rs` 定义宿主 `ThemeRegistry` 的 portable 契约 `ui.theme_registry/v1`。`register(name, Theme)` 验证完整拥有型定义，返回 `CallEffect<()>`；`list()` 返回 `frappe` 及当前有效注册名称。UI 的列表、补全、选择与宿主配置共用 Appearance 中这份注册表；`ui.theme_control/v3` 是同一权威的受限管理门面。`provider` 通过显式名称选择。

注册调用经宿主调用通道取得真实调用者上下文，并 pin 活跃 owner。名称规则与配置一致，`frappe`、`provider` 为保留名，重复注册被拒绝，扩展注册总数最多256。定义先通过完整编译与8MiB预算检查，再写入带独立 token 的注册项。宿主保存撤销回执，组件初始化失败或退役时按原调用生命周期回收；旧回执只匹配原 token。

官方 `theme-module` 的 `OfficialThemes` 注入 `ThemeRegistryClient`，初始化先生成全部定义，再逐项注册 `latte/mocha/macchiato/legacy`。`ThemeDefinitions` 的 `ui.theme_definitions/v1.themes()` 保留模块静态定义导出与官方装配身份；用户可选名称统一由注册表提供。

退役未选中的注册项时只撤销该项。退役当前选中项时，以原 overrides 和颜色模式编译宿主 `frappe`，再复核 token 与主题 revision，原子移除注册并提交回退、清理 provider 来源状态。编译期间若有新选择提交，清理会重新观察当前状态；回退编译错误沿清理结果返回。

## 提供者与能力边界

- `ui.highlights/v2`：组件声明 `name/purpose`，退役只撤销自己的声明，主题赋值保留。
- `ui.theme/v2`：只读有效 Theme 与 revision。
- `ui.theme_control/v2`：可信宿主原生兼容替换；仍应用同一份用户 overrides。
- `ui.theme_control/v3`：可信主题管理能力，`list/select/configure/reload/snapshot` 直接收发结构化 ComponentValue。变更方法返回业务 `Result<u64, ThemeFailure>`，区分 RevisionConflict、UnknownTheme、InvalidTheme、Provider；外层桥接错误使用 composition_compat::Result。
- `ui.theme_provider/v2.snapshot()`：返回 Theme，在 provider 模式下按身份更新或显式 reload 读取。
- `ui.theme_provider/v3`：`revision()` 返回轻量 revision，`snapshot()` 返回 `ProviderSnapshot { revision, theme }`。provider 模式的受管监视任务每100ms检查 revision，只有变化时读取全量主题；两代接口并存时优先 v3。

v3 提供者每次原子更新整份快照后必须递增 revision。编译前后同时复核提供者身份、revision、独立请求令牌和主题 CAS；同代坏候选按尝试过的 revision 负缓存。独立令牌也保护无内部 revision 的 v2，重叠 reload 的旧快照在提交前拒绝。快照分别公开最后有效来源和最近尝试来源。provider 卸载保留最后有效主题；v3 卸载时抑制已有默认 v2 的自动接管，显式 `reload` 或 `select provider` 可重新选择当前有效提供者。

管理能力只授予宿主和明确可信的扩展。应用清单按 `ui.theme_control` 接口族限制普通组件；宿主新装配须保持这一边界。

内容的 Document/Surface/Markdown 只携带语义组。外部 `DocumentStyle.foreground/background` 的任何非空值均拒绝；保留空字段只用于协议结构。`add` 旧效果位仅转为 `text.*` 组，`remove` 非零拒绝。宿主原生旧颜色适配转换为语义用途组。

## 颜色能力

`color_mode` 接受 `auto`、`truecolor`、`256`、`16`、`mono`，显式设置优先于环境探测：

- `auto`：`NO_COLOR` 存在或 `TERM=dumb` 使用 mono；`COLORTERM=truecolor/24bit` 使用 truecolor；`TERM` 包含 `256color` 使用256色；其余使用16色。背景亮暗由选中主题决定。
- truecolor 保留官方 RGB；256色以 RGB 欧氏距离映射到标准 xterm256 调色板；16色映射到标准 ANSI16 近似，实际色值由终端调色板决定。
- mono 去掉前景、背景和下划线颜色，保留效果；选中使用反显，错误和焦点仍有粗体/下划线，原有选中箭头和状态文字保留。

降色与焦点状态仅参与 paint，文本、Markdown、Tree-sitter、Buffer/tree revision 和几何缓存键保持原状态。共享 Buffer 在各 Window 中可分别呈现 focused/unfocused 选中和边框。

## 语义组与来源

Catppuccin 语义映射中，顶栏 ui.topbar 与底栏 ui.statusbar 使用 crust，模式块 ui.mode 使用 blue，覆盖整个矩形；ui.backdrop 指定轻遮罩的混合目标，保留原背景及正文。
共享分割线使用 ui.border.unfocused；平铺面板默认无四周边框，详情浮窗可自选 border/title/backdrop。最高 dim 浮窗下的画面只暗化一次，关闭即恢复原单元格；Completion 保持无遮罩。真彩色前景以六分之一权重向主题目标混合，保留色差；256/16色和 mono 保留前景，仅撤下粗体强调。遮罩始终移除 DIM；modal 与 backdrop 独立，窗口标题仅显示语义名称。

上下文条只消费 Ui.context_status 显示插口中的冻结用量；尚未接入时显示“上下文未知”。上游须提供 agent、revision、source 计数口径、used/capacity 与互斥 parts；切换 agent 后过滤另一 agent 的用量。
细条使用垂直居中的▬，┄表示尚可使用的输入余量；整条宽度对应扣除输出预留和安全余量后的 input_budget。已用区按输入分量着色，条内左侧标注使用率，右侧标注剩余 token 与百分比；窄窗口只保留余量百分比。超预算显示超出量，余量固定为零；硬窗口和输出预留在检视详情中展示。
读数集中在条内；左侧百分比与轨道之间、轨道与右侧余量之间各留一个空格。分项图例只在上下文检视详情中显示。缓存命中以供应商缓存读取量除以总输入，显示百分比；缺失指标显示未知。窄窗口把供应商缓存事实放到模式行，宽窗口置于色条前。

宿主 Frappe 与官方模块主题包含 ui.text/surface/muted/accent/title、ui.border.focused/unfocused、ui.selected.focused/unfocused；diagnostic.error/warning/info/success；diff.add/delete/context/header；Markdown、syntax 捕获与工具状态组。

图表预声明 `diagram.text/border/edge/label/surface/source/error`。宿主 Frappe 与官方模块主题为正文、源码、错误组赋值；图布局属于独立 renderer。

四 flavor 的26色逐项来自官方 [palette v1.8.0](https://github.com/catppuccin/palette/tree/v1.8.0)，2026-11-22 核对。宿主最小色表位于 `themes/catppuccin/frappe.json`，官方完整色表位于 `../theme-module/resources/palette.json`，MIT 许可位于 `themes/catppuccin/LICENSE`。宿主与模块共用 `theme_from_palette` 语义映射，`legacy` 定义位于模块的 `src/legacy.rs`。选中背景使用 surface2/surface0；语义用途映射由应用维护。

## 验证

```sh
cargo test -p magumu_theme_module --test theme_palette
cargo test -p magumu_tui --test theme_settings
cargo test -p magumu_tui --test theme_runtime
cargo test -p magumu_tui --test semantic_content
python3 app/tests/pty_official_themes.py
python3 app/tests/pty_presentation.py
```

主题测试覆盖官方色表、能力降级、严格配置、共享窗口焦点、命令/结构化管理、动态 revision、坏链接、声明来源、注册撤销、退役回退与仅 paint 计数。官方主题 PTY 固定最小宿主，晚编译官方组件薄入口，通过实际选色和回退观察三轮加载/物理卸载，并检查零 Run；展示 PTY 使用本地 HTTP 的真实 agent 回复核对配置覆盖颜色、换主题后的 VT 颜色、源码/成图/错误回退、固定宿主动态 renderer 及模型请求计数。构建与运行方法见[应用指南](../../app/README.md)。
