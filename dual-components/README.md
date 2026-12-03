# Echo / Greeter 共享组件

同一份 Rust 业务、接口、依赖和初始化实现，可静态安装，也可通过稳定 C ABI v2 部署。消费者始终使用生成的 `EchoClient`，业务调用内部直接使用 `Value`；原生边界使用 MessagePack

组件关系：

- `Greeter`：前缀回显，提供可逆资源与初始化登记
- `Echo`：显式注入 `GreeterClient`，提供异步等待、依赖调用、宿主回调、返回回调、类型化 `Counter` 对象及资源回执
- `Audit`：与 Echo 共用实例状态的第二接口
- `Child`：可选子组件，随真实宿主所有权树退役
- `Deployment`：将 Greeter 根、Echo/Audit 子节点、可选 Child 孙节点组合为可独立部署的产品；复用原工厂，不重写业务或依赖

所有公开接口、方法、生成客户端和输入结构都有中文文档，crate 开启 `deny(missing_docs)`。输入类型为 `GreeterInputs`、`EchoInputs`、`ChildInputs`、`DeploymentInputs`，只包含数据。依赖通过 `#[inject]` 声明，不藏在 JSON 配置里

## 内置

```sh
cargo run -p example --bin dual_components -- builtin
```

入口通过 `app.install::<Deployment>(inputs)` 安装，与直接分别安装 `Greeter`、`Echo` 使用同一业务工厂。只使用这个业务 crate 的宿主不需要依赖原生动态加载器

## 原生模块

本包业务库为rlib；同包薄入口[`module.rs`](module.rs)以独立cdylib example
`composition_dual_components_module`构建，只选择
`Module::from_component::<Deployment>()`，复用同源接口、分派与依赖。
原生加载器列在dev-dependencies，ABI符号仅由example导出。

Linux，在工作区根执行：

```sh
cargo build -p composition_dual_components --example composition_dual_components_module
cargo run -p example --features native --bin dual_components -- \
  ffi "${CARGO_TARGET_DIR:-$PWD/target}/debug/examples/libcomposition_dual_components_module.so"
```

macOS 使用 `libcomposition_dual_components_module.dylib`；Windows 使用 `composition_dual_components_module.dll`。这些是产物命名规则，实机验证平台见项目验收记录

`--profile dev`对应`debug/examples/`，`--profile release`对应
`release/examples/`；此模块用于示例，官方应用发行目标由
`app/distribution.json`单独声明。

外置入口通过既有 `NativeLibrary` 加载模块，将其根作为受管代码服务发布，再经 `prepare_component_module` 和 `install_prepared` 安装。模块创建、描述、清单生成与准备阶段不初始化业务，初始化只在宿主激活工厂时发生

两种入口运行同一个消费者，实际断言文本与 `u64::MAX`、业务拒绝与 `Script` 错误、异步调用、双向回调、自回调、返回对象、多接口、子图，以及输出转换失败后仍然执行逆操作。关闭作用域后验证资源归零，退出时验证端点和原生实例归零

## Manager 清单

生成真实清单，显式传入已存在的模块路径和输出路径：

```sh
cargo run -p example --bin dual_components -- manifest \
  "${CARGO_TARGET_DIR:-$PWD/target}/debug/examples/libcomposition_dual_components_module.so" \
  /tmp/dual-components.json
```

清单 `backend=native`、`target.kind=assembly`。完整 `AssemblyDefinition` 和每层 `inputs` 直接从同源 `PortableAssembly` 工厂取得，再通过正式 `AssemblyInstance` 序列化，包含完整契约、名义输入图与子图；不手写或删减描述。动态库路径写为已校验的绝对路径

名义输入使用正式 `$composition_input` version 1 封装，保留 Record、Variant、Bytes 和整数种类；不要手工将名义输入改成普通 JSON Map

在已启动的应用 TUI 中：

```text
/component load /tmp/dual-components.json
/component list
/component reload dual-components
/component unload dual-components
```

产品根自带 Greeter 依赖提供者，无需预先加载 Lua 示例或安装另一个服务。Manager 仍负责权限、候选发布、所有权和卸载；清单不能自行授予可信权限

## 回归

```sh
cargo test -p example --bin dual_components
cargo test -p composition_native --test shared
cargo build -p example --features native --bin dual_components
DUAL_COMPONENTS_BIN="${CARGO_TARGET_DIR:-$PWD/target}/debug/dual_components" \
  cargo test -p composition_native --test shared
RUSTDOCFLAGS='-D missing_docs -D rustdoc::broken_intra_doc_links' \
  cargo doc -p composition_dual_components --no-deps
```

`compat-native/tests/shared.rs` 直接引用本 crate，固定测试宿主后再单独编译薄模块。它保留完整基础回归：依赖替换、旧对象与撤权、初始化失败、取消观察、资源清理、Faulted 保留代码和退出归零。测试中的旧角色名用显式别名映射，不维护第二份业务实现

正式产品回归在独立临时cdylib fixture中编译`dual-components/module.rs`，
引用同一业务rlib，验证三层真实所有权树。fixture在宿主固定后单独构建。
设置`DUAL_COMPONENTS_BIN`时额外调用已固定的示例二进制，实际执行`ffi`与
`manifest`并回读完整名义输入；示例宿主保持固定。
