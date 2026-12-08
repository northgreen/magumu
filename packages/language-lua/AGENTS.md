# Lua语言组件

composition_language_lua只生成cdylib，src/lib.rs导出composition_lua::portable::module，宿主app/agent普通依赖不得链接解释器。内置Rust Backend保留在compat-lua供公开API和旧示例使用，不能作为app运行路径的隐式回退

Backend发现与编译工厂使用v2契约，Description/Prepare/Instantiate均为稳定ComponentValue记录；options经Data限制，capabilities为枚举，OptionsSchema不接受能力。原生模块须按ABI v2重编译，不回退旧JSON载荷

- tests/runtime.rs：测试宿主固定后才构建语言库，发现服务退役/更换不重跑旧实例，编译工厂可离线继续实例化，宿主hash和资源归零；Linux在执行脚本/对象调用并释放最后代码租约后检查真实映像卸载，线程仍保持活动
- tests/kernel.rs：完整u64、空值/空列表、名义类型、受管任务/流、子组件继承预算、模块内对象调用经Kernel保留逆操作LIFO
- tests/restricted.rs：有权消费者不能向语言回调泄露私有目录
- tests/faults.rs：逆操作失败保留Faulted和代码租约，不强卸载
- tests/continue.rs：编译工厂跨ABI产生三阶段Continue，逐阶段记录副作用，退役按逆序释放并核对端点归零
- tests/assembly.rs：结构化inputs、多接口同owner共享VM、真实孙组件、整图prepare后撤销Backend发现入口、最终阶段发布集合检查、图授权撤销在存活Lua中即时生效及候选revision冲突；不等于已覆盖原生assembly Backend或批次替换事务

构建cargo build -p composition_language_lua。正常生产宿主不能自动执行Cargo或探测并加载随机库；使用清单显式指定路径。packages/test-support/language.rs只用于测试期间独立编译和动态加载
