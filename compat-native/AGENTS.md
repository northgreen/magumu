# 原生动态模块

composition_native 通过稳定 C ABI 连接宿主与独立编译的可信 Rust 模块；不依赖双方 Rust ABI 一致

- abi.rs：版本1函数表、临时字节writer及不透明实例
- wire.rs：严格Serde协议，值、能力、请求和响应
- sdk.rs：模块端单线程future轮询、独立请求恢复、Host能力调用和一次性逆操作回执

语言VM可以用Host.forget_guest撤销本实例生成的派生对象，target0不得移除。模块销毁显式clear calls/undos/objects以打断闭包捕获Host形成的本地Rc环；不能用此路径掩盖failed inverse，Faulted Session仍保留代码
- portable.rs：自动导出宏生成的数据方法到SDK的适配，拒绝直接搬运GuestContext/LocalUndo
- typed.rs：NativeValue、Callback/RemoteObject及Published对象/回调、EffectValue；native_interface生成NativeExport，Host作为受控能力注入
- loader/mod.rs：可信库加载、版本检查、实例/代码租约、宿主回调调度与回执执行
- loader/codec.rs：动态Value/Wire转换，能力只解析已委托的实例内ID
- examples/host.rs：固定宿主；examples/module为独立构建模块及Lua客户端

所有语言/模块对象保持在所属LocalSet，不为Library状态、解释器或Rc添加unsafe Send。NativeApi只含不可变函数指针，自动满足Sync，无需unsafe实现。native step必须非阻塞；宿主等待Pending时让出执行，模块Host回调不能同步重入仍借用的模块对象

输入字节仅在step中借用，writer立即复制输出。内存由分配方释放；不跨ABI传Rust容器、Future、trait object、TypeId。create无外部副作用，destroy不得跨ABI panic；export_module捕获unwind但不能防止abort或内存破坏

Root对象、派生对象、在途请求和逆操作持有Session/库租约。GuestLease按模块target去重，最后引用释放后发送Release；模块target描述不能中途变更。Host能力表属于模块实例，显式release或销毁释放，不能把数字ID当成跨实例授权。根对象target=0保留到Session销毁

结果解码和输出契约错误必须保留模块回执。逆操作失败、ABI故障或损坏响应必须保留Session和代码，try_close不能越过残留实例。不得把故障钉住当成正常资源泄漏而强制清空；实际无法安全自动恢复时保留到进程退出

Module::from_export使用portable_contract，只公布无宿主Context且不返回TypedEffect的数据方法；完整方法优先用native_interface，也可使用低层SDK。不得把仅支持数据的适配描述成可跨ABI传任意Rust引用

完整类型化模块使用native_interface及Module::from_native，支持Host注入、Callback、PublishedObject/PublishedCallback及EffectValue；不需要手动分派。SDK与宏都不得在数据转换失败时丢弃EffectValue中的逆操作。接收的Host能力在release前可跨多次调用保留，返回的Guest能力以共享GuestLease保持代码，禁止提前Release或把同一target换成其他契约

测试必须先固定宿主，再单独编译未知模块，并比较宿主hash；应包含正常卸载、旧代次、逆操作失败、Lua重入和ABI panic。运行cargo test -p composition_native及工作区Clippy。Linux为已验收平台，其他平台不宣称已实测
