# 共享双部署业务

包名composition_dual_components，业务rlib仅依赖composition_compat。
同包module.rs是独立cdylib example，名为composition_dual_components_module；
composition_native列在dev-dependencies，仅用于ABI入口和测试。
构建使用`cargo build -p composition_dual_components --example composition_dual_components_module`，
开发库位于共享target/debug/examples/。此模块用于双部署示例。

lib.rs 是 Echo/Greeter、Audit、Counter、Child 的唯一业务与接口声明；Echo 通过同源 inject 依赖 Greeter，重复注入用于验证依赖去重，动态身份只在 prepare 求值

所有公开字段、方法、生成 Inputs 和 Client 保持中文文档；开启 deny(missing_docs)，不以 allow 绕过公开 API 文档检查

deployment.rs 只组合 Greeter 根、Echo/Audit 子及 Child 孙；从准备工厂取完整 requires/provides 并委托 activate，既不复制依赖或接口定义，也不初始化业务或创建运行时及服务目录

packages/compat-native/tests/shared.rs 通过本 crate 运行完整基础回归，fixtures/shared_component.rs 仅保留旧测试角色名的显式别名；不要把业务实现复制回 fixture

工厂创建、ABI describe、schema、prepare 和 Manager 清单生成必须无业务初始化。输入包含故障开关供完整回归，正常示例设为 false；失败清理必须保留 Faulted，禁止强清租约
