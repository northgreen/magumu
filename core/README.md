# composition_core

用于动态组合**可信进程内组件**的小型 Rust 运行时，依据论文 [A Programming Paradigm for Spatiotemporal Composability（2026），v1](https://arxiv.org/pdf/2608.25512v1) 实现

组件声明依赖和服务，通过 Context 获取资源，为每个成功副作用提供逆操作。移除组件只撤销它自己的副作用；移除提供者时，先等待使用者清理，再释放旧服务

## 运行示例

```sh
cargo run -p core --example example
```

同包的 [`example` 可执行示例](examples/README.md) 注册两个真实事件回调；移除 A 后，B 保持原激活代次继续工作；替换提供者后，B 重新激活；关闭后监听器归零

输出含义如下：

```text
移除 A 后：仍有 1 个真实监听器，B 的激活代次为 1
替换提供者后：B 的激活代次为 2
关闭后：真实监听器为 0
```

以上为输出含义，程序当前使用英文标签

## 组件 API

`Component` 包含不可变的 `ComponentSpec` 和工厂，每次激活都由工厂创建新的 `Activation`。配置通过工厂闭包捕获，同一个工厂可以供多个实例共享

```rust
use composition_core::{Activation, BoxFuture, Component, ComponentSpec, Context,
    Effect, Result, Runtime, Step, Undo, View};
use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};

struct Counter(Arc<AtomicUsize>);
impl Activation for Counter {
    fn next(&mut self, ctx: Context) -> BoxFuture<'_, Result<Step>> {
        let count = self.0.clone();
        Box::pin(async move {
            ctx.effect("counter", move || async move {
                count.fetch_add(1, Ordering::SeqCst);
                Ok(Effect::new((), Undo::new(move |_| async move {
                    count.fetch_sub(1, Ordering::SeqCst);
                    Ok(())
                })))
            }).await?;
            Ok(Step::done())
        })
    }
}

# #[tokio::main]
# async fn main() -> Result<()> {
let live = Arc::new(AtomicUsize::new(0));
let factory_count = live.clone();
let component = Component::new("counter", ComponentSpec::new(),
    move || Counter(factory_count.clone()));
let runtime = Runtime::new(); // 在已有的 Tokio 运行时内创建
let id = runtime.insert(component, View::default()).await?;
runtime.settle().await?;
assert_eq!(live.load(Ordering::SeqCst), 1);
runtime.retire(id).await?; // 提交退役请求，不代表清理已经完成
runtime.settle().await?;
assert_eq!(live.load(Ordering::SeqCst), 0);
runtime.shutdown().await?;
# Ok(())
# }
```

`Step::Continue(undo)` 产生迭代边界；`Step::Done(undo)` 也会记录最终逆操作。`ctx.effect` 可以在后续步骤失败前登记已经成功的子步骤。逆操作接收清理专用 Context，仍可调用本次激活原先绑定的提供者

### 服务与访问

- `Key<S>::new("namespace.service")` 是带类型与命名空间的键，不是外部 ABI 标识
- `ComponentSpec::inject(key)` 或 `inject_with(key, metadata)` 声明服务消费
- `ComponentSpec::provide(key)` 预留服务槽位，即使实例尚未激活也保留
- `ctx.provide(key, value).await` 安装绑定，只有 ACTIVE 提供者可被发现
- `ctx.call(key, operation).await` 检查声明与激活身份，再对已提交提供者执行带类型的 `Operation<S>`
- 操作返回 `Effect<Output>`；只读操作使用 `Effect::read(output)`
- `ctx.spawn(component, view).await` 创建有归属的子实例，并登记退役逆操作
- 子实例把继承声明落实为有效依赖，在自身清理期间独立钉住继承服务

逆操作只能影响自己的注册或资源。运行时串行化控制状态变更，不会自动串行化任意服务内部操作；服务必须自行控制并发。可信适配器内部可以借用服务，但不能通过返回值泄漏服务引用或能力

### 域与拦截

`view.isolate(key, RealmId::new())` 派生一个视图，把逻辑键解析到另一个域，父视图保持不变。服务提供冲突只发生在同一域内

`Metadata` 为服务定义满足结合律的合并方式及默认单位元。声明元数据与上下文元数据合并时，上下文位于右侧；派生拦截层把自己的元数据作为右操作数与继承值合并

`view.intercept(key, metadata)` 创建派生层；`update_intercept` 替换该层实时元数据。每次调用读取当前策略，无需改变使用者激活代次。用单位元移除层贡献。同一键的操作与策略层必须使用一致的元数据类型，否则返回 `TypeMismatch`

### 观察与修订

`status()` 返回状态、激活代次、已提交绑定身份、待执行逆操作数量、失败副作用标签和阻塞原因。阻塞原因区分缺失依赖、强连通环、在途操作，以及阻止提供者释放的使用者

`settle()` 等待状态转换进入静止状态。缺失或循环依赖会形成静止的 Inactive 实例，不属于启动失败。`settle_timeout(duration)` 只停止观察并返回 `TransitionStalled(snapshot)`，已接受的工作继续执行

父实例开启下一次激活前，上一代已退役且清理完毕的子实例按子节点优先顺序移除，释放服务预留，以便新一代重新创建

实例存在期间，`retire(id)`单调且幂等。
`remove(id)`要求实例已退役、已清理且无子节点；
`remove_tree(id)`按子节点优先顺序移除清理完毕的子树。
`revise(id, component, view)`先退役并移除旧子树，再插入新实例，
尽可能保留父级归属。修订等待全局静止；运行时存在清理故障时返回错误

## 失败与恢复边界

启动失败会回滚已知成功副作用，并保持 Failed 状态；不会在环境不变时无限重试。显式修订才会创建新的重试实例

清理失败会保持 Faulted，保留更早的逆操作和已提交依赖，阻止不安全的提供者拆卸。`settle` 和 `shutdown` 返回 `Faulted(snapshot)`，不能宣称清理完成。失败的 FnOnce 逆操作已经消耗，无法自动重试；嵌入应用必须处理不可恢复的残留资源

一旦接受获取资源或逆操作，就会独立于调用者取消继续推进。若相应 future 永不返回，退役可能无限延迟。适配器应合作式执行并具有边界，通过快照检查停滞；强行中止不是安全恢复

停止外层 Tokio 运行时前，必须调用并等待 `shutdown()`。丢弃 Runtime/Context 不会执行异步清理；直接关闭 Tokio 仍可能中止其任务

线程绑定的嵌入语言应在Tokio `LocalSet`中使用`Runtime::new_local()`，
内核通过`spawn_local`留在所属线程。内核代理仍满足Send，
真实的非Send解释器对象、工厂与逆操作由
[`composition_compat`](../compat/README.md)本地注册表保存。
[LuaJIT后端](../compat-lua/README.md)和
`cargo run -p core --example lua`展示该路径

本运行时不是沙箱或原生代码热加载器。已发消息、已提交事务和任意全局写入都不会回滚。任意 Rust 回调都可能绕过 Context；保证仅适用于具备有效逆操作、满足跨组件独立性要求的合作式操作。panic 恢复只能处理已知副作用，不能恢复未跟踪的外部修改

## 测试

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

测试使用内存服务和受控异步通知。有界的属性测试 DAG 模型对照插入、退役调度与真实存活资源数量；测试覆盖不等于形式化证明
