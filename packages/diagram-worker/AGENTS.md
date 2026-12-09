# 便携Mermaid worker

包名`magumu_diagram_worker`，二进制固定为`magumu-diagram-worker`，与应用邻接安装。协议固定`NEXT-DIAGRAM/1`，不复制宿主与worker实现，也不引入Node、浏览器、网络或agent/TUI正常依赖

`data.rs`是DTO唯一来源，`component`可选feature仅生成稳定ComponentValue描述。
`backend.rs`拥有源码预算、Unicode占位还原、布局及网格校验；
普通中文不编码；复合字素采用源中不存在的等显示宽度单码点保护。
`flowchart.rs`复用上游严格解析与布局，自绘常用节点与普通边；
`flowchart_layout.rs`补标题外侧通道并保留退让锚点的源端连接位。
独立方向子图按真实目标边界选择路由轴，不能复用全图方向。
`cells.rs`按显示列存字素，`detour.rs`在有界网格中避开真实节点。
子图标题行不可穿越；宽字头和续列不能被线条或半格文字拆开。
跨字素连字按整串宽度存储；多行边标签逐行放入完整空白矩形。
子图合成布局节点不是业务节点，跨边必须绑定原始成员，不能依赖迭代顺序。
特殊形状/边与其他类型保留完整上游绘制路径，不做输出字符串删空白补丁。
`complexity.rs`排除引号、节点标签、边标签和注释后检查结构预算。
标签字节仍受8192源码上限约束，不能把显示说明的单词数当节点数。
flowchart/graph额外限制不同候选标识符和subgraph嵌套，语法仍由后端校验。
`diagnostics.rs`拒绝上游部分成功。TUI只装配组件、取消与进程生命周期；
锁定的figurehead解析警告存储在线程局部容器，诊断订阅亦限定当前同步调用；
`tests/warning_isolation.rs`以双线程屏障和属性身份验证警告归属与消费清空。
`platform.rs`/`windows.rs`由宿主及worker共用，
不在宿主执行worker_main或全局limits。隔离守卫不代替Child的kill+wait回收

`tests/protocol.rs`使用CARGO_BIN_EXE运行当包产物核验协议/CJK/拒绝坏输入。
`tests/compact.rs`通过相同真实worker检查几何、箭头和多类型字素恢复。
`tests/geometry.rs`检查跨子图标题、反向分叉、连字及多行边标签。
宿主集成进程测试串行运行，避免不同测试争用全局两个worker槽位。
`tests/diagram.rs`保留真实core类型矩阵与所有原断言，
dev-dependencies仅在测试时加载宿主/TUI；独立cargo check --bin不加载它们。
Linux进程限额、取消与回收仍由TUI进程测试验证

```sh
cargo build -p magumu_diagram_worker --bin magumu-diagram-worker
cargo test -p magumu_diagram_worker
cargo check -p magumu_diagram_worker --target x86_64-pc-windows-gnu
CC_aarch64_apple_darwin=clang cargo check -p magumu_diagram_worker \
    --bin magumu-diagram-worker --target aarch64-apple-darwin
```

跨目标check只验证编译，不宣称链接或实机运行。上游psm需要目标汇编编译器，Linux交叉检查macOS可使用已安装clang，不安装SDK或放宽预算。用户指南统一见`doc/dev/tui/MERMAID.org`
