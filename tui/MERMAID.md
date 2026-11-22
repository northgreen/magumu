# Markdown Mermaid（2026）

闭合的 `mermaid` 代码围栏在后台生成终端文本图，未闭合围栏继续显示源码。绘制与收键不解析图表。错误显示明确的失败类型和原文，不丢弃消息

默认后端是纯 Rust figurehead，固定提交 `ba20125c6dde3b263f4d2d40377a6173563098ff`，MIT，来源 https://github.com/Mootikins/figurehead-rs 。它是 Mermaid 子集后端，不承诺 Mermaid.js 全语法兼容，不安装 Node、浏览器或在线渲染服务。2026-11-22 的公开 crates.io 0.4.3 缺 ER/mindmap；仓库固定版本包含这些实现

## 构建与使用

除了应用，还需构建并把隔离 worker 放在应用可执行文件旁边：

```sh
cargo build -p next-agents -p next_tui --bins
```

开发构建两者均位于根 `target/debug/`。worker 缺失、失败、超时或平台未提供硬内存隔离时，保留源码；不悄悄切换到宿主内无限额计算

分发使用 `sh app/package.sh /path/to/install`，同时安装应用、worker和推荐配置；可设置`NEXT_AGENTS_PROFILE=dev`使用开发构建。不能只复制next-agents而遗漏worker

````markdown
```mermaid
flowchart LR
    A[开始] --> B[完成]
```
````

`/diagram-source [on|off]` 切换本 UI 会话的图表与完整源码，无参数反转状态。它经过统一命令与 Action 目录，可在 Keymap 中绑定 `command:/diagram-source`，没有另设不可配置物理按键

窄窗口按显示列裁剪，不把连线折成段落。跨裁剪边界的宽字素整体省略，不输出半个汉字或 emoji。当前不提供图内独立水平滚动；用源码模式查看被裁剪内容

## 类型矩阵

下面是合成源码经真实 core DTO 调用和独立 worker 的测试范围：

| 类型 | 已验证行为 |
| --- | --- |
| flowchart / graph | TD、BT、LR、RL 四方向、节点与连线 |
| sequenceDiagram | 双参与者与消息 |
| classDiagram | 继承关系与字段 |
| stateDiagram-v2 | 初始状态、状态转换 |
| erDiagram | 实体与带名称的基数关系 |
| gitGraph | commit、branch、checkout |
| mindmap | root 与两分支 |

其他图类型明确返回 `Unsupported` 并显示源码。复杂语法依赖固定后端；解析器报告跳过语句或警告时拒绝部分成功，不能用缺节点的图替代完整源码。指令、脚本、链接和不安全控制字符不执行；输入中的 HTML 不作为 HTML 渲染

中文、ZWJ emoji、组合字素先变为 ASCII 占位再还原，按 `unicode-width` 显示列保持后端坐标。为避免上游字符画布丢字，非 ASCII 标签可能留有额外空白，不宣称与浏览器排版相同

## 预算与取消

- 源码最多 8KiB、64 行/分号语句、512 空白词元；保守词法计数最多64个标识/文本词元，限制节点上界，箭头片段最多128。复杂标签也计入词元预算，可能比实际节点上限更早回退
- 默认网格 256 列、256 行、32768 单元格；接口允许上限512列/512行/65536单元格。展开超过任一预算即回退，不裁掉内容后冒充完整图
- 默认墙钟200ms，可显式设置1—1000ms。全宿主同时最多两个隔离 worker，满额返回 `QueueFull`
- Linux worker 启动即将地址空间限制为192MiB、CPU限制为1秒；父进程限制管道输出512KiB，超时/取消后 kill 并 wait。其他平台尚无硬内存隔离，默认只显示源码
- 取消或新的文档代次拒绝旧结果。后台任务只持有拥有型 DTO，不持 UI 借用；调用未来被丢弃时取消令牌跟随释放
- 组件图缓存最多16项/1MiB，键为源码、所有布局选项、后端实例代次。Markdown缓存仍按展开容量8MiB/256项和批次租约约束，同Run旧活跃版本淘汰；源码切换与提供者替换失效对应投影

## 扩展接口与主题

独立 core 接口 `ui.diagram_renderer/v1` 的 `render(Request) -> Reply` 由 `component_interface` 生成，默认组件用 `derive(Component)` 装配。Request/Options/Reply/Row/Failure 均为稳定名义 `ComponentValue` DTO，无 JSON 字符串封包

`next_tui::diagram::{contract, install, checked_reply}` 供宿主和扩展装配使用。返回数据必须满足原 generation、显示模式、网格预算、合法 `diagram.*` 组名和无终端控制字符。替换/卸载提供者会清理旧几何并重投影，迟到旧提供者结果拒绝提交，卸载后显示源码

默认文本图统一引用 `diagram.text`；源码详情用 `diagram.source`，错误标题用 `diagram.error`。内容不提供硬颜色。主题提供者可将这些组链接到自己的正文/诊断组；没有赋值时继承基础样式。换主题只 paint，不重新解析 Markdown 或布局图表

## 本地验证

```sh
cargo test -p next_tui --test diagram --test diagram_desktop
cargo test -p next_tui --lib diagram
cargo clippy -p next_tui --all-targets -- -D warnings
cargo build -p next_tui --example diagram_fixture
python3 tui/tests/pty_diagram.py target/debug/examples/diagram_fixture
python3 app/tests/pty_presentation.py
```

PTY需要pyte，依赖见app/tests/requirements.txt。合成夹具核验基础VT与裁剪；应用级pty_presentation使用隔离HOME、临时Journal和本地HTTP，实际agent SSE先输出未闭合源码、再闭合为flowchart与mindmap，检查主题/源码切换、80列窗口、Unsupported错误与原文。应用启动后才编译未知原生renderer，同路径重编译替换和卸载均不改变宿主hash、不重放模型/工具。其内嵌Cargo须由调用方持有集成锁，详见应用README。7列网格和宽字素裁剪由精确布局测试覆盖
