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

以下为 `ThemeSettings` 的 JSON 配置结构，供宿主配置解析使用：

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

这不是当前 app 根配置中可直接添加的字段。应用配置连接应解析此结构后调用上述宿主入口；主题库不自行读取用户文件或扫描工作区

省略字段默认 `theme=provider`、`color_mode=auto`、空 overrides。未知字段、未知颜色模式、重复配置字段和 palette/groups 内的重复键均拒绝；未知主题、颜色、缺失链接、循环链接和效果 add/remove 冲突在编译时拒绝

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

内置主题包含 ui.text/surface/muted/accent/title、ui.border.focused/unfocused、ui.selected.focused/unfocused；diagnostic.error/warning/info/success；diff.add/delete/context/header；Markdown、syntax 捕获与工具状态组

图表预声明 `diagram.text/border/edge/label/surface/error`。这些是配色用途，不表示主题模块实现 Mermaid 解析或图布局

四 flavor 的26色逐项来自官方 [palette v1.8.0](https://github.com/catppuccin/palette/tree/v1.8.0)，2026-11-22 核对。原始色表和 MIT 许可保存在 `themes/catppuccin/palette.json` 与 `themes/catppuccin/LICENSE`。应用的语义用途映射不是官方色表的一部分；选中背景直接使用 surface2/surface0，不把混色伪称官方色值

## 验证

```sh
cargo test -p next_tui --test theme_palette
cargo test -p next_tui --test theme_settings
cargo test -p next_tui --test theme_runtime
cargo test -p next_tui --test semantic_content
```

运行本地内存宿主与真实 TestBackend 单元格，覆盖完整104色、能力降级、严格配置、共享窗口焦点、命令/结构化管理、动态 revision、坏链接、声明来源、卸载和仅 paint 计数；不读取真实配置或调用付费模型
