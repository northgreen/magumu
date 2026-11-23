# 便携Mermaid worker

包名`next_diagram_worker`，二进制固定为`next-diagram-worker`，与应用邻接安装。协议固定`NEXT-DIAGRAM/1`，不复制宿主与worker实现，不引入Node、浏览器、网络或agent/TUI正常依赖

`data.rs`是DTO唯一来源，`component`可选feature仅生成稳定ComponentValue描述。
`backend.rs`拥有源码预算、Unicode占位还原、布局及网格校验；
`complexity.rs`排除引号、节点标签、边标签和注释后检查结构预算。
标签字节仍受8192源码上限约束，不能把显示说明的单词数当节点数。
flowchart/graph额外限制不同候选标识符和subgraph嵌套，语法仍由后端校验。
`diagnostics.rs`拒绝上游部分成功。TUI只装配组件、取消与进程生命周期；
`platform.rs`/`windows.rs`由宿主及worker共用，
不在宿主执行worker_main或全局limits。隔离守卫不代替Child的kill+wait回收

`tests/protocol.rs`使用CARGO_BIN_EXE运行当包产物核验协议/CJK/拒绝坏输入。
`tests/diagram.rs`保留真实core类型矩阵与所有原断言，
dev-dependencies仅在测试时加载宿主/TUI；独立cargo check --bin不加载它们。
Linux进程限额、取消与回收仍由TUI进程测试验证

```sh
cargo build -p next_diagram_worker --bin next-diagram-worker
cargo test -p next_diagram_worker
cargo check -p next_diagram_worker --target x86_64-pc-windows-gnu
CC_aarch64_apple_darwin=clang cargo check -p next_diagram_worker \
    --bin next-diagram-worker --target aarch64-apple-darwin
```

跨目标check只验证编译，不宣称链接或实机运行。上游psm需要目标汇编编译器，Linux交叉检查macOS可使用已安装clang，不安装SDK或放宽预算。用户指南统一见`../tui/MERMAID.md`
