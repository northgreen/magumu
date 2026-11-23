//! Run from the workspace root with: cargo run -p example
use composition_core::*;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

type Listeners = Arc<Mutex<BTreeMap<&'static str, fn()>>>;
#[derive(Clone, Default)]
struct Registry(Listeners);
const EVENTS: Key<Registry> = Key::new("demo.events");

struct Register(&'static str, fn());
impl Operation<Registry> for Register {
    type Output = ();
    type Metadata = ();
    fn execute(self, service: &Registry, _: ()) -> BoxFuture<'_, Result<Effect<()>>> {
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

struct Fire;
impl Operation<Registry> for Fire {
    type Output = usize;
    type Metadata = ();
    fn execute(self, service: &Registry, _: ()) -> BoxFuture<'_, Result<Effect<usize>>> {
        Box::pin(async move {
            let callbacks = service
                .0
                .lock()
                .unwrap()
                .values()
                .copied()
                .collect::<Vec<_>>();
            for callback in &callbacks {
                callback();
            }
            Ok(Effect::read(callbacks.len()))
        })
    }
}

#[derive(Clone)]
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
    runtime.retire(a_id).await?;
    runtime.settle().await?;
    assert_eq!(ctx.call(EVENTS, Fire).await?, 1);
    assert_eq!(runtime.status().await?.get(b_id).unwrap().epoch, 1);
    println!(
        "after removing A: {} real listener remains, B epoch=1",
        registry.0.lock().unwrap().len()
    );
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
