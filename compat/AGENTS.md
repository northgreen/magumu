# 语言兼容层

包名 `composition_compat`，不依赖解释器

- `interface.rs`：语言无关的 Definition/Backend/Loader、版本化接口身份、受管 GuestContext 和内核代理激活
- `executor.rs`：LocalSet 分发器、本地可调用对象与逆操作所有权；真实语言对象保持 !Send，只有句柄和结果跨越内核命令边界
- `value.rs`：有所有权的跨语言值与可调用能力
- `resources.rs`：本地 TaskHandle 和有界 StreamHandle、合作式取消、关闭优先级
- `tests/local.rs`：非 Send 资源获取、等待者取消、精确线程归属和动态接口身份回归

所有本地操作与逆操作通过 spawn_local 执行，不占用分发器借用。不得跨脚本 await 持有 RefCell 借用，也不得为语言对象实现不安全的 Send。内核 Runtime::new_local 也必须留在同一个 LocalSet

只有内核接管的操作可以直接调用端点。使用 GuestContext::invoke/call 保证取消安全的逆操作登记。资源获取后输出转换失败，必须用保留逆操作的 Effect::failed，不能直接返回 Err 丢失清理责任

服务处理器接收调用者 Context，句柄调用代表显式能力委托。接口名是版本化名义契约，不是结构模式；动态名称映射到唯一内核键，不泄漏静态字符串

导出脚本函数通过 GuestContext::pin_installed 钉住创建自己的激活，不是钉住调用者。CallLease 必须随内核回复传递，避免取消泄漏计数；Drop 通过命令释放。拒绝已结束代次的句柄。提供者租约保护在途执行，不保证未来任意外部副作用

运行 `cargo test -p composition_compat` 和工作区 Clippy。先 shutdown 运行时，再 executor.close。close 必须拒绝待执行或失败逆操作，不能仅因丢弃可调用引用就宣称资源已清理
