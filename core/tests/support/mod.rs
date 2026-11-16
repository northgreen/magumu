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

pub type Trace = Arc<Mutex<Vec<String>>>;
pub fn record(trace: &Trace, label: impl Into<String>) {
    trace.lock().unwrap().push(label.into());
}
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
pub fn component<F, Fut>(name: &str, spec: ComponentSpec, run: F) -> Component
where
    F: Fn(Context) -> Fut + Clone + Send + Sync + 'static,
    Fut: Future<Output = Result<()>> + Send + 'static,
{
    Component::new(name, spec, move || Once(Some(run.clone())))
}
pub async fn settled(runtime: &Runtime) -> Snapshot {
    runtime
        .settle_timeout(Duration::from_secs(3))
        .await
        .unwrap()
}

#[derive(Clone, Default)]
pub struct Registry {
    pub entries: Arc<Mutex<BTreeSet<String>>>,
    pub alive: Arc<AtomicBool>,
    pub trace: Trace,
}
pub const KEY: Key<Registry> = Key::new("test.registry");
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
pub struct Register(pub &'static str);
impl Operation<Registry> for Register {
    type Output = ();
    type Metadata = ();
    fn execute(self, registry: &Registry, _: ()) -> BoxFuture<'_, Result<Effect<()>>> {
        let registry = registry.clone();
        Box::pin(async move {
            assert!(registry.alive.load(Ordering::SeqCst));
            registry.entries.lock().unwrap().insert(self.0.into());
            record(&registry.trace, format!("add {}", self.0));
            Ok(Effect::new(
                (),
                Undo::new(move |ctx| async move {
                    // Cleanup reads the OLD committed provider, after it has gone
                    // out of service but before its resource has been released.
                    ctx.call(KEY, Count).await?;
                    registry.entries.lock().unwrap().remove(self.0);
                    record(&registry.trace, format!("remove {}", self.0));
                    Ok(())
                }),
            ))
        })
    }
}
pub struct Count;
impl Operation<Registry> for Count {
    type Output = usize;
    type Metadata = ();
    fn execute(self, registry: &Registry, _: ()) -> BoxFuture<'_, Result<Effect<usize>>> {
        Box::pin(async move {
            assert!(registry.alive.load(Ordering::SeqCst));
            Ok(Effect::read(registry.entries.lock().unwrap().len()))
        })
    }
}
pub fn consumer(name: &str, entry: &'static str) -> Component {
    component(
        name,
        ComponentSpec::new().inject(KEY),
        move |ctx| async move { ctx.call(KEY, Register(entry)).await },
    )
}
