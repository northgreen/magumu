# composition_core

A small Rust runtime for dynamically composing **trusted in-process components**, based on [A Programming Paradigm for Spatiotemporal Composability (2026), v1](https://arxiv.org/pdf/2608.25512v1)

Components declare dependencies and services, acquire resources through a Context, and hand the runtime an inverse for every successful effect. Removing a component reverts only its effects. Removing a provider drains its consumers before releasing the old service

## Run the demonstration

```sh
cargo run -p example
```

The separate [`example` workspace member](../example/README.md) registers two real event callbacks, removes A while B keeps running at the same activation epoch, replaces the provider (B reactivates), and shuts down with zero listeners

```text
after removing A: 1 real listener remains, B epoch=1
after provider replacement: B epoch=2
after shutdown: 0 real listeners
```

## Component API

A `Component` contains an immutable `ComponentSpec` and a factory producing a fresh `Activation` for each activation episode. Bind configuration by capturing it in the factory; factories can be shared across instances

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
let runtime = Runtime::new(); // inside an existing Tokio runtime
let id = runtime.insert(component, View::default()).await?;
runtime.settle().await?;
assert_eq!(live.load(Ordering::SeqCst), 1);
runtime.retire(id).await?; // request, not a claim of completed disposal
runtime.settle().await?;
assert_eq!(live.load(Ordering::SeqCst), 0);
runtime.shutdown().await?;
# Ok(())
# }
```

`Step::Continue(undo)` yields an iterator boundary; `Step::Done(undo)` also records its final inverse. `ctx.effect` can register successful substeps before a later step fails. Undo operations receive a cleanup Context, so they can still invoke the episode's original providers

### Services and access

- `Key<S>::new("namespace.service")` is typed and namespaced; it is not an external ABI identifier
- `ComponentSpec::inject(key)` or `inject_with(key, metadata)` declares consumption
- `ComponentSpec::provide(key)` reserves a service slot even while the instance is inactive
- `ctx.provide(key, value).await` installs a binding; only ACTIVE providers are discoverable
- `ctx.call(key, operation).await` checks the declaration and activation identity, then executes a typed `Operation<S>` against the committed provider
- Operations return `Effect<Output>`; read-only operations use `Effect::read(output)`
- `ctx.spawn(component, view).await` creates an owned child, tracked by a retirement inverse
- Child instances materialize inherited declarations as effective dependencies, pinning inherited services through child cleanup

Use operations whose inverses affect only their own registration/resource. The runtime serializes control-state changes, not arbitrary service internals: service implementations must provide their own concurrency control. Operations receive borrowed services inside trusted adapters; do not leak service references or capabilities through outputs

### Realms and interception

`view.isolate(key, RealmId::new())` derives a view resolving that logical key in another realm. The parent stays unchanged. Provisions conflict only within the same realm

`Metadata` defines a service's associative merge with a default identity. Declaration metadata is merged with context metadata, giving the context the right operand. Derived interception layers merge inherited metadata with their own layer on the right

`view.intercept(key, metadata)` creates a derived layer; `update_intercept` replaces that layer's live metadata. Every invocation reads the current policy without changing the consumer's epoch. Removing a layer's contribution uses the metadata identity value. All operations/policy layers for a key must agree on metadata type or return `TypeMismatch`

### Observation and revision

`status()` returns states, epochs, committed binding identities, pending undo counts, failed-effect labels and blockers. Blockers distinguish missing dependencies, strongly connected cycles, in-flight operations and consumers preventing provider release

`settle()` waits for transitions to reach a quiet state. Missing/cyclic dependencies are quiet Inactive instances, not startup failures. `settle_timeout(duration)` only stops observation and returns `TransitionStalled(snapshot)`; accepted work continues

Before a parent begins another activation episode, retired and drained children from its previous episode are removed children first, releasing their provision reservations so the new episode can recreate them

`retire(id)` is monotone and idempotent while the instance exists. `remove(id)` requires a retired, drained, childless instance; `remove_tree(id)` removes a drained subtree children first. `revise(id, component, view)` retires/removes the old subtree and inserts a fresh instance, preserving its parent ownership when possible. Revision waits for global settle and returns an error if the runtime has a cleanup fault

## Failure and recovery boundary

Startup failures roll back known successful effects and latch Failed. They do not retry endlessly against an unchanged environment. A new revision is an explicit retry

Cleanup failures latch Faulted, retain earlier inverses and committed dependencies, and block unsafe provider teardown. `settle` and `shutdown` return `Faulted(snapshot)` rather than declaring cleanup complete. Failed FnOnce inverses are consumed and cannot automatically be retried; the embedding application must handle unrecoverable residual resources

Once accepted, an acquisition or undo is driven to completion independently of caller cancellation. Inertial steps may therefore delay retirement indefinitely if their futures never return. Use cooperative, bounded adapters and inspect stalled transitions; forced abort is not safe recovery

Always call and await `shutdown()` before stopping the embedding Tokio runtime. Dropping a Runtime/Context handle does not perform asynchronous cleanup, and dropping Tokio itself can still abort its tasks

For thread-bound embedded languages, use `Runtime::new_local()` inside a Tokio `LocalSet`. All kernel tasks then use `spawn_local` on that owner thread. Core proxies still satisfy Send; actual non-Send interpreter objects, factories and inverses are supported through the [`composition_compat`](../compat/README.md) local registry. The [`LuaJIT backend`](../compat-lua/README.md) and `cargo run -p example --bin lua` demonstrate this path

This is not a sandbox or native-code hot loader. The runtime does not roll back sent messages, committed transactions, or arbitrary global writes. Arbitrary Rust callbacks can bypass Context; guarantees apply to cooperative operations with valid inverses and the required cross-component independence. Panic handling recovers known effects, not untracked external mutations

## Tests

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

The tests use memory services and controlled asynchronous notifications. A bounded property-based DAG model compares insertion/retirement schedules and actual live resource counts, without treating test coverage as a formal proof
