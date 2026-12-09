# Mermaid准备与隔离后端

`magumu_diagram_worker`定义共享DTO，启用`component`后提供稳定ComponentValue描述；`service.rs` 用component_interface和derive(Component)发布 `ui.diagram_renderer/v1`。`integration.rs` 在UI准备阶段创建/关闭core Scope，复核提供者代次；不跨await借用Ui

`backend.rs`转交共享库校验源码、复杂度和网格；共享库的`diagnostics.rs`拒绝上游报告跳过语句的部分成功。`process.rs`执行邻接或`MAGUMU_DIAGRAM_WORKER`绝对路径的纯Rust worker，不执行shell，也不继承宿主环境或请求网络。共享库`platform.rs`在Unix读入前施加地址空间/CPU限额；`windows.rs`以Job Object持有内存预算和kill-on-close，附加成功才发送源码，worker读完握手后核验Job。不能把Job核验放在读入前造成父子附加竞态

管道以`NEXT-DIAGRAM/1`协商版本，输入/输出线程必须同时受父进程墙钟、取消与Drop回收约束。`run_with_launcher`只用于替换测试启动边界，生产始终使用可信安装worker；错误/畸形/超额输出不得当作成功。平台实测边界见doc/dev/tui/MERMAID.org，未安装的目标不能声称已编译通过

共享target的`cargo test --lib`不重建worker。跨工作树测试须先构建同版worker并复制到独立临时目录，以`MAGUMU_DIAGRAM_WORKER`指定该不可变副本；不能把其他工作树覆盖的旧协议worker误报为当前实现失败。进程级队列测试和真实启动夹具共用测试互斥锁，不修改生产的双worker配额

`commands.rs` 的 `/diagram-source` 通过统一命令/Action目录切换会话投影，不写业务历史，也不新增固定物理按键。源详情是显式协议字段，不通过diagnostic文本猜测类型

Markdown只在闭合且匹配长度/字符的围栏准备图表；流式未闭合与失败保留原文。图表NativeBlock.clip_grid由块适配按真实字素列裁剪，不修改scene布局底层。替换renderer需要同时失效Markdown缓存、history_lines与projection_cache，且不能因换主题重新布局

缓存必须按展开容量计费，保留同Run旧活跃版本淘汰及Prepared批次租约。不要把主题颜色或当前窗口宽度混进固定网格布局键。固定后端源码含中文字素占位还原；还原必须保持ASCII占位的显示列数，避免右侧连线偏移

真实core类型矩阵在`packages/diagram-worker/tests/diagram.rs`，由worker包提供CARGO_BIN_EXE路径并验证生产邻接查找指向同一产物；Desktop主题仅paint、源码切换、后端替换/卸载回退在`diagram_desktop.rs`；进程限额/取消/回收在`process_tests.rs`；真实VT验收见`packages/tui/tests/pty_diagram.py`和合成示例`packages/tui/examples/diagram_fixture.rs`。用户说明在`doc/dev/tui/MERMAID.org`
