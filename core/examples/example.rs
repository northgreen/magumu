//! 用内核公开 API 演示服务依赖、可逆监听注册、选择性退役与提供者替换
//!
//! Registry 保存真实回调，core 维护绑定与激活代次；Undo 撤销对应使用者的注册
//! 运行 cargo run -p core --example example，断言回调数、代次及关闭后的空注册表
use composition_core::*;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

type Listeners = Arc<Mutex<BTreeMap<&'static str, fn()>>>;
#[derive(Clone, Default)]
/// 共享服务数据；不承担内核的激活或回收状态
struct Registry(Listeners);
const EVENTS: Key<Registry> = Key::new("demo.events");

/// 一次注册产生一份逆操作，退役 A 不会清除 B 的监听
struct Register(&'static str, fn());
impl Operation<Registry> for Register {
    type Output = ();
    type Metadata = ();
    fn execute(
        self,
        service: &Registry,
        _: (),
    ) -> BoxFuture<'_, Result<Effect<()>>> {
        let entries = service.0.clone();
        Box::pin(async move {
            entries.lock().unwrap().insert(self.0, self.1);
            println!("register {}", self.0);
            Ok(Effect::new(
                (),
                Undo::new(move |_| async move {
                    entries.lock().unwrap().remove(self.0);
                    println!("unregister {}", self.0);
                    Ok(())
                }),
            ))
        })
    }
}

/// 无资源副作用的事件分发操作，返回实际执行的回调数
struct Fire;
impl Operation<Registry> for Fire {
    type Output = usize;
    type Metadata = ();
    fn execute(
        self,
        service: &Registry,
        _: (),
    ) -> BoxFuture<'_, Result<Effect<usize>>> {
        Box::pin(async move {
            let callbacks = service
                .0
                .lock()
                .unwrap()
                .values()
                .copied()
                .collect::<Vec<_>>();
            // 复制后释放锁再调用用户回调，防止回调重入注册表时持锁
            for callback in &callbacks {
                callback();
            }
            Ok(Effect::read(callbacks.len()))
        })
    }
}

#[derive(Clone)]
/// 同一激活实现的两种角色：无 listener 时发布服务，否则注册受管监听
struct Demo {
    registry: Registry,
    listener: Option<(&'static str, fn())>,
    context: Arc<Mutex<Option<Context>>>,
}
impl Activation for Demo {
    fn next(&mut self, ctx: Context) -> BoxFuture<'_, Result<Step>> {
        Box::pin(async move {
            if let Some((name, callback)) = self.listener {
                ctx.call(EVENTS, Register(name, callback)).await?;
                *self.context.lock().unwrap() = Some(ctx);
            } else {
                ctx.provide(EVENTS, self.registry.clone()).await?;
            }
            Ok(Step::done())
        })
    }
}

/// 声明角色所需依赖，工厂只克隆每次激活的输入，不提前执行注册
fn main_component(name: &str, demo: Demo) -> Component {
    let spec = if demo.listener.is_some() {
        ComponentSpec::new().inject(EVENTS)
    } else {
        ComponentSpec::new().provide(EVENTS)
    };
    Component::new(name, spec, move || demo.clone())
}
#[tokio::main]
async fn main() -> Result<()> {
    let runtime = Runtime::new();
    let registry = Registry::default();
    let base = Demo {
        registry: registry.clone(),
        listener: None,
        context: Arc::default(),
    };
    let provider = runtime
        .insert(main_component("provider", base.clone()), View::default())
        .await?;
    let a = Demo {
        listener: Some(("A", || println!("A received event"))),
        ..base.clone()
    };
    let b = Demo {
        listener: Some(("B", || println!("B received event"))),
        context: Arc::default(),
        ..base.clone()
    };
    let saved = b.context.clone();
    let a_id = runtime
        .insert(main_component("A", a), View::default())
        .await?;
    let b_id = runtime
        .insert(main_component("B", b), View::default())
        .await?;
    runtime.settle().await?;
    let ctx = saved.lock().unwrap().clone().unwrap();
    assert_eq!(ctx.call(EVENTS, Fire).await?, 2);
    // 选择性退役只撤销 A 的效果，B 的绑定和代次必须稳定
    runtime.retire(a_id).await?;
    runtime.settle().await?;
    assert_eq!(ctx.call(EVENTS, Fire).await?, 1);
    assert_eq!(runtime.status().await?.get(b_id).unwrap().epoch, 1);
    println!(
        "after removing A: {} real listener remains, B epoch=1",
        registry.0.lock().unwrap().len()
    );
    // 提供者替换使依赖它的 B 重建；旧 ctx 不可冒充新绑定
    runtime
        .revise(
            provider,
            main_component("replacement", base),
            View::default(),
        )
        .await?;
    runtime.settle().await?;
    let ctx = saved.lock().unwrap().clone().unwrap();
    assert_eq!(ctx.call(EVENTS, Fire).await?, 1);
    assert_eq!(runtime.status().await?.get(b_id).unwrap().epoch, 2);
    println!(
        "after provider replacement: B epoch={}",
        runtime.status().await?.get(b_id).unwrap().epoch
    );
    runtime.shutdown().await?;
    assert!(registry.0.lock().unwrap().is_empty());
    println!("after shutdown: 0 real listeners");
    Ok(())
}
