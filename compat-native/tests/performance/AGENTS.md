# 测量夹具约束

- allocator.rs：宿主及动态模块分别纳入的System实际分配器事件计数，不分配内存来记录事件
- fixture.rs：先固定宿主SHA256，再离线晚编译唯一包；RAII只清理自有包产物
- service.rs：本地与FFI共用Echo、returned/abandoned对象压力业务声明，不依赖TUI
- ../performance.rs：codec、本地/FFI、模块分配器读数、实例及20轮内核映像/RSS观测
- ../fixed_product.rs：无业务实现链接的宿主，通过运行时describe和Object消费正式展示器

测量夹具独立profile关闭debug和incremental；宿主沿用根profile。
对照测量须保持相同profile并注明增量设置，共享CARGO_TARGET_DIR及工作区wrapper。
必须同时保留物理映像观测和受管实例计数，不能以try_close成功替代实际卸载。
诊断模式不能作为默认真实业务验收的替代。测量结果写仓库外/tmp交接文件，
本目录文档仅描述测量方法与边界
