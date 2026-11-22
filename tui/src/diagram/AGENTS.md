# Mermaid准备与隔离后端

`data.rs` 定义稳定ComponentValue DTO，`service.rs` 用component_interface和derive(Component)发布 `ui.diagram_renderer/v1`。`integration.rs` 在UI准备阶段创建/关闭core Scope，复核提供者代次；不跨await借用Ui

`backend.rs` 在边界校验源码、复杂度和网格；`diagnostics.rs` 拒绝上游报告跳过语句的部分成功。`process.rs` 只执行与宿主同目录的纯Rust worker，不执行shell、不继承宿主环境、不请求网络；worker在读入前施加Linux地址空间/CPU限额。父进程的墙钟、输出、并发、取消与Drop回收不可移除。未实现硬内存隔离的平台必须源码回退

`commands.rs` 的 `/diagram-source` 通过统一命令/Action目录切换会话投影，不写业务历史、不新增固定物理按键。源详情是显式协议字段，不通过diagnostic文本猜测类型

Markdown只在闭合且匹配长度/字符的围栏准备图表；流式未闭合与失败保留原文。图表NativeBlock.clip_grid由块适配按真实字素列裁剪，不修改scene布局底层。替换renderer需要同时失效Markdown缓存、history_lines与projection_cache，且不能因换主题重新布局

缓存必须按展开容量计费，保留同Run旧活跃版本淘汰及Prepared批次租约。不要把主题颜色或当前窗口宽度混进固定网格布局键。固定后端源码含中文字素占位还原；还原必须保持ASCII占位的显示列数，避免右侧连线偏移

真实core类型矩阵在 `tui/tests/diagram.rs`；Desktop主题仅paint、源码切换、后端替换/卸载回退在 `diagram_desktop.rs`；进程限额/取消/回收在 `process_tests.rs`；真实VT验收见 `tui/tests/pty_diagram.py` 和合成示例 `tui/examples/diagram_fixture.rs`。用户说明在 `tui/MERMAID.md`
