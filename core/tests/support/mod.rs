//! 内存注册表测试夹具；真实Operation/Undo记录增删及提供者释放顺序
//! 所有观察走公开Runtime，锁只保护同步记录，不跨用户await
#![allow(dead_code)]
use composition_core::*;
use std::time::Duration;
use std::{
    collections::BTreeSet,
    future::Future,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

/// 同步事件轨迹，供断言真实调用顺序
pub type Trace = Arc<Mutex<Vec<String>>>;
/// 追加一个事实，离开此函数即释放锁
pub fn record(trace: &Trace, label: impl Into<String>) {
    trace.lock().unwrap().push(label.into());
}
/// 创建每场测试独立的轨迹
pub fn trace() -> Trace {
    Arc::new(Mutex::new(Vec::new()))
}

struct Once<F>(Option<F>);
impl<F, Fut> Activation for Once<F>
where
    F: FnOnce(Context) -> Fut + Send + 'static,
    Fut: Future<Output = Result<()>> + Send + 'static,
{
    fn next(&mut self, ctx: Context) -> BoxFuture<'_, Result<Step>> {
        let run = self.0.take().expect("one step");
        Box::pin(async move {
            run(ctx).await?;
            Ok(Step::done())
        })
    }
}
/// 将单次激活闭包包装为可重复创建的工厂；每个代次只执行一次run
pub fn component<F, Fut>(name: &str, spec: ComponentSpec, run: F) -> Component
where
    F: Fn(Context) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Result<()>> + Send + 'static,
{
    Component::new(name, spec, move || Once(Some(run.clone())))
}
/// 有界等待安静并要求成功；三秒只约束观察，不代替清理顺序断言
pub async fn settled(runtime: &Runtime) -> Snapshot {
    runtime
        .settle_timeout(Duration::from_secs(3))
        .await
        .unwrap()
}

/// 每场共享的一份内存服务，alive暴露释放早于使用者的违规
#[derive(Clone, Default)]
pub struct Registry {
    /// 当前存活监听注册
    pub entries: Arc<Mutex<BTreeSet<String>>>,
    /// 提供者底层资源是否仍可使用
    pub alive: Arc<AtomicBool>,
    /// 获取及逆操作的事件事实
    pub trace: Trace,
}
/// 原生服务槽，所有使用者复用同一身份
pub const KEY: Key<Registry> = Key::new("test.registry");
/// 先登记底层资源回执再发布服务，保证服务撤回后才释放资源
pub fn provider(name: &str, registry: Registry) -> Component {
    component(name, ComponentSpec::new().provide(KEY), move |ctx| {
        let registry = registry.clone();
        async move {
            let resource = registry.clone();
            ctx.effect("registry resource", move || async move {
                resource.alive.store(true, Ordering::SeqCst);
                Ok(Effect::new(
                    (),
                    Undo::new(move |_| async move {
                        resource.alive.store(false, Ordering::SeqCst);
                        record(&resource.trace, "provider undo");
                        Ok(())
                    }),
                ))
            })
            .await?;
            ctx.provide(KEY, registry).await
        }
    })
}
/// 登记具名监听，逆操作只移除自身注册
pub struct Register(pub &'static str);
impl Operation<Registry> for Register {
    type Output = ();
    type Metadata = ();
    fn execute(
        self,
        registry: &Registry,
        _: (),
    ) -> BoxFuture<'_, Result<Effect<()>>> {
        let registry = registry.clone();
        Box::pin(async move {
            assert!(registry.alive.load(Ordering::SeqCst));
            registry.entries.lock().unwrap().insert(self.0.into());
            record(&registry.trace, format!("add {}", self.0));
            Ok(Effect::new(
                (),
                Undo::new(move |ctx| async move {
                    // 旧提供者虽已停止发现，清理仍走committed绑定，
                    // Count同时证明底层资源尚未提前释放
                    ctx.call(KEY, Count).await?;
                    registry.entries.lock().unwrap().remove(self.0);
                    record(&registry.trace, format!("remove {}", self.0));
                    Ok(())
                }),
            ))
        })
    }
}
/// 只读查询；检查提供者仍存活且不产生真实清理条目
pub struct Count;
impl Operation<Registry> for Count {
    type Output = usize;
    type Metadata = ();
    fn execute(
        self,
        registry: &Registry,
        _: (),
    ) -> BoxFuture<'_, Result<Effect<usize>>> {
        Box::pin(async move {
            assert!(registry.alive.load(Ordering::SeqCst));
            Ok(Effect::read(registry.entries.lock().unwrap().len()))
        })
    }
}
/// 创建只订阅自身entry的使用者，便于检验兄弟回执互不干扰
pub fn consumer(name: &str, entry: &'static str) -> Component {
    component(
        name,
        ComponentSpec::new().inject(KEY),
        move |ctx| async move { ctx.call(KEY, Register(entry)).await },
    )
}
