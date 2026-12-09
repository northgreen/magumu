# Git / Jujutsu 进程提供者

本包实现 `magumu_agent::vcs` 的传输中立后端；普通宿主只依赖协议。
业务库为rlib；`ProcessProvider`通过同包`module.rs`的独立cdylib example
`magumu_vcs_module`导出，目录对象共享同一后端与仓库锁。构建命令为
`cargo build -p magumu_vcs_provider --example magumu_vcs_module`，开发库位于
共享`target/debug/examples/`，安装到发布根`modules/`。

- 进程使用 argv，取消后 wait 并回收输出责任；返回取消前完成安全清理
- 删除授权绑定账本、目标目录和管理目录实例，路径名字本身没有删除权限
- 保留 `PathValue` 原生表示；持久账本与 JJ 输出解析禁止有损转码
- `tests/vcs.rs` 的路径替换、空目录、非 UTF-8 与 ignored 文件断言须保留
- 外部进程仍可能竞态改名；文件系统 TOCTOU 边界见 `doc/dev/agent/VCS.org`

运行 `cargo test -p magumu_vcs_provider` 验证真实 Git/JJ 和 C ABI。
