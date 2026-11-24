# Echo / Greeter 原生模块

共享业务 [`composition_dual_components`](../dual-components/) 的薄 cdylib 封装，只选择完整 `Deployment` 工厂并导出稳定 C ABI v2。没有第二份业务、接口或依赖声明，创建工厂不初始化组件

```sh
cargo build -p composition_dual_components_module
```

Linux 产物为 `target/debug/libcomposition_dual_components_module.so`，macOS 为同名 `.dylib`，Windows 为 `composition_dual_components_module.dll`。设置 `CARGO_TARGET_DIR` 时使用该目录下的 `debug/`

双部署运行命令、同一 `EchoClient` 消费者及 Manager 清单生成见[共享组件指南](../dual-components/README.md)。清单使用 `target.kind=assembly`，不能把完整组件工厂当作普通业务接口直接发布
