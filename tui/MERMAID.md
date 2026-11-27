# Markdown Mermaid（2026）

闭合的 `mermaid` 代码围栏在后台生成终端文本图，未闭合围栏继续显示源码。绘制与收键不解析图表。错误显示明确的失败类型和原文，不丢弃消息

默认后端是纯 Rust figurehead，固定提交 `ba20125c6dde3b263f4d2d40377a6173563098ff`，MIT，来源 https://github.com/Mootikins/figurehead-rs 。它是 Mermaid 子集后端，不承诺 Mermaid.js 全语法兼容，不安装 Node、浏览器或在线渲染服务。2026-11-22 的公开 crates.io 0.4.3 缺 ER/mindmap；仓库固定版本包含这些实现

## 构建与使用

除了应用，还需构建并把隔离 worker 放在应用可执行文件旁边：

```sh
cargo build -p magumu -p magumu_diagram_worker --bins
```

开发构建两者均位于根 `target/debug/`。worker 缺失、失败、超时或平台未提供硬内存隔离时，保留源码；不悄悄切换到宿主内无限额计算

独立worker只需`cargo build -p magumu_diagram_worker --bin magumu-diagram-worker`，不编译agent/TUI及TLS依赖。宿主通过同一库复用协议DTO、输入/网格校验与布局实现；`component` feature仅为宿主生成组件契约描述

分发使用 `sh app/package.sh /path/to/install`，同时安装应用、worker和推荐配置；可设置`MAGUMU_PROFILE=dev`使用开发构建。不能只复制magumu而遗漏worker

Windows使用 `pwsh -File app/package.ps1 -Destination 'C:\Apps\next agents'`，同时复制两个`.exe`和示例配置。标准安装优先查找宿主邻接的worker；特殊部署可用`MAGUMU_DIAGRAM_WORKER`指定绝对可执行路径，拒绝相对路径。路径直接交给系统进程API，不经过shell；可包含空格、中文和shell元字符。此变量是可信程序路径配置，不能指向不可信文件

宿主与worker使用`NEXT-DIAGRAM/1`版本前缀；版本不匹配、坏UTF-8或畸形回复均返回`Backend`并保留源码。更新安装时应同时替换两产物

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

中文等单码点宽字直接参与显示列测量。ZWJ emoji、组合字素使用源码中
未出现的等宽单码点占位，渲染后恢复完整字素，不追加占位空白。
孤立零宽字素明确返回 `InvalidSource`，不输出列坐标漂移的图

子图标题行保留独立绕行通道，跨子图连线从侧边进入。
多行边标签逐行放置，不覆盖框线或箭头；宽字续列不能单独覆写。

flowchart/graph 中仅含矩形、圆角矩形、判断节点及普通箭头/无箭头实线的图，
复用固定后端的严格解析和分层布局，由 worker 自有显示列画布绘制。
判断框使用完整多行边框与 `◇` 角；标签保留 `<br>` 换行，按30显示列折行。
纵向层间距为3行，横向为6列以容纳分支标签；分叉、合流、循环边与嵌套
子图保留。路由遇到节点时在有界网格内正交绕行，边标签只占未使用单元格，
放不下完整标签或路由时返回 `GridBudget`，不覆盖边框或截掉标签

其他形状、特殊边及其他图类型继续使用原后端完整绘制路径，仍使用等宽
字素保护；这些路径的形状和间距保留上游行为，不承诺统一紧凑排版

视觉参考（2026-11-24）：Pi Mermaid 扩展调用的
[beautiful-mermaid 1.1.3](https://github.com/lukilabs/beautiful-mermaid)，
尤其 `src/ascii/shapes/diamond.ts` 的多行方框菱形角约定。
该项目为MIT许可，Copyright (c) 2026 Craft Docs。
本实现自行编写Rust画布和绘制逻辑，没有复制其TypeScript实现，也不引入
Node、浏览器或宿主线程布局

## 预算与取消

- 源码最多 8KiB。引号、节点标签、`|边标签|` 和注释不计入结构预算，
  标签内的换行、分号、类型名和箭头不作为图结构。
  去除这些正文后最多64个非空行/分号语句、512个空白词元、128个箭头片段。
  flowchart/graph 最多64个不同的候选节点标识、16层 subgraph；
  重复引用不累加，样式指令不算节点。未加引号的边说明仍保守计入候选标识。
  所有标签原文仍占源码字节，语法与实际网格由布局后端继续校验
- 默认网格 256 列、256 行、32768 单元格；接口允许上限512列/512行/65536单元格。展开超过任一预算即回退，不裁掉内容后冒充完整图
- 默认墙钟200ms，可显式设置1—1000ms。全宿主同时最多两个隔离 worker，满额返回 `QueueFull`
- Linux和macOS等Unix worker启动时用`setrlimit`将地址空间限制为192MiB、CPU限制为1秒，限额设置失败时拒绝布局
- Windows父进程在发送源码前将worker放入匿名Job Object，设置192MiB进程及整个Job提交内存限制和kill-on-close；worker收到输入后核验Job预算，拒绝无隔离独立执行。受外层Job策略限制而无法附加时明确回退源码
- 父进程限制管道输出512KiB；墙钟/取消同时覆盖输入写入和输出读取，超时/取消后kill并wait，RAII关闭Windows Job。Unix虚拟地址空间和Windows提交内存是各自平台的预算语义，不当作相同RSS指标
- 取消或新的文档代次拒绝旧结果。后台任务只持有拥有型 DTO，不持 UI 借用；调用未来被丢弃时取消令牌跟随释放
- 组件图缓存最多16项/1MiB，键为源码、所有布局选项、后端实例代次。Markdown缓存仍按展开容量8MiB/256项和批次租约约束，同Run旧活跃版本淘汰；源码切换与提供者替换失效对应投影

## 扩展接口与主题

独立 core 接口 `ui.diagram_renderer/v1` 的 `render(Request) -> Reply` 由 `component_interface` 生成，默认组件用 `derive(Component)` 装配。Request/Options/Reply/Row/Failure 均为稳定名义 `ComponentValue` DTO，无 JSON 字符串封包

`magumu_tui::diagram::{contract, install, checked_reply}` 供宿主和扩展装配使用。返回数据必须满足原 generation、显示模式、网格预算、合法 `diagram.*` 组名和无终端控制字符。替换/卸载提供者会清理旧几何并重投影，迟到旧提供者结果拒绝提交，卸载后显示源码

默认文本图统一引用 `diagram.text`；源码详情用 `diagram.source`，错误标题用 `diagram.error`。内容不提供硬颜色。主题提供者可将这些组链接到自己的正文/诊断组；没有赋值时继承基础样式。换主题只 paint，不重新解析 Markdown 或布局图表

## 本地验证

```sh
cargo test -p magumu_diagram_worker -- --test-threads=1
cargo test -p magumu_tui --test diagram_desktop
cargo test -p magumu_tui --lib diagram
cargo clippy -p magumu_tui --all-targets -- -D warnings
cargo build -p magumu_tui --example diagram_fixture
python3 tui/tests/pty_diagram.py target/debug/examples/diagram_fixture
python3 app/tests/pty_presentation.py
sh app/tests/packaged_diagram.sh
```

PTY需要pyte，依赖见app/tests/requirements.txt。合成夹具核验基础VT与裁剪；应用级pty_presentation使用隔离HOME、临时Journal和本地HTTP，实际agent SSE先输出未闭合源码、再闭合为flowchart与mindmap，检查主题/源码切换、80列窗口、Unsupported错误与原文。应用启动后才编译未知原生renderer，同路径重编译替换和卸载均不改变宿主hash、不重放模型/工具。其内嵌Cargo须由调用方持有集成锁，详见应用README。7列网格和宽字素裁剪由精确布局测试覆盖

worker 的 `tests/compact.rs` 使用 Cargo 产物验证截图同类夹具的尺寸、
判断框两侧显示列、分叉/合流箭头、四方向循环与独立方向的嵌套子图，
并跨类型检查中文、emoji、组合字素和占位撞源。
`tests/diagram.rs` 同时经真实组件调用按宿主默认预算渲染该夹具。
这些进程测试串行运行，避免不同测试争用宿主全局两个worker槽位

平台验收边界（2026-11-23）：Linux已执行真实内核限额、超额映射拒绝、堵塞输入/过大输出、超时/取消与wait回收，以及带空格/元字符安装目录的真实CJK mindmap。完整独立worker通过`x86_64-pc-windows-gnu`与`aarch64-apple-darwin`目标的`cargo check`，不带ring/agent/TUI依赖。macOS交叉检查使用已安装的clang编译psm汇编，无需Apple SDK：

```sh
cargo check -p magumu_diagram_worker --bin magumu-diagram-worker \
    --target x86_64-pc-windows-gnu
CC_aarch64_apple_darwin=clang cargo check -p magumu_diagram_worker \
    --bin magumu-diagram-worker --target aarch64-apple-darwin
```

检查不链接可执行程序，未在macOS/Windows实机运行；两平台发布前需本机验证启动、限额及取消策略

`packaged_diagram.sh`是独立双产物冒烟，使用含空格/元字符的安装目录和隔离HOME，以本地HTTP真实回复核验CJK flowchart与mindmap，不依赖动态模块替换。完整动态renderer验收仍使用原`packaged_presentation.sh`，两项不能互相替代。已安装的`aarch64-unknown-linux-gnu`目标通过完整worker的离线`cargo check`；Android aarch64仅检查Unix平台隔离模块，未声明整个应用支持Android
