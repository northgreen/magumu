# Mermaid隔离进程

`magumu-diagram-worker`是应用的纯Rust图表计算进程，须与`magumu`安装在同一目录，不需要Node、浏览器或在线服务

```sh
cargo build -p magumu -p magumu_diagram_worker --bins
sh packages/app/package.sh /path/to/install
```

单独构建worker使用`cargo build -p magumu_diagram_worker`，不编译agent、TUI或TLS实现。共享库提供宿主和worker使用的同一协议、数据类型及校验，保留源码预算、网格预算和进程限额

使用、支持的图类型、失败行为与平台验收边界见[Mermaid指南](../../doc/dev/tui/MERMAID.org)
