# Rust composition kernel

`core/` is a Rust 2024 workspace member (`core` package, `composition_core` library), using Tokio for trusted in-process components. Shared dependency versions, lockfile and build output live at the workspace root

## Semantic contract

Source: [A Programming Paradigm for Spatiotemporal Composability, v1 (2026)](https://arxiv.org/pdf/2608.25512v1), §§3–5

- `ComponentSpec` is immutable after insertion; `inject` and `provide` define the component interface
- Registry/reservations/lifecycle state have one writer, the runtime coordinator; user futures never execute on the coordinator
- Runtime::new_local binds all kernel tasks to the current LocalSet. Compatibility proxies remain Send, while actual !Send factories/services/inverses live in composition_compat's local registry
- Key::unique allocates an opaque dynamic identity under a static diagnostic label; runtime interface names stay owned by compatibility registries, never leaked into static memory
- Context::pin_installed returns a CallLease in the command reply, pinning an exported function's owner during execution; dropping either the lease or its unread reply queues Unpin. Never replace this with a bare acknowledgement that can leak the counter on cancellation
- O-Insert reserves provisions even for inactive or failed instances; uniqueness is per typed key and realm
- O-Retire is monotone; O-Remove requires retired, drained, childless instances
- L-Begin fixes the committed view and starts a fresh activation epoch
- L-Iter records each inverse before checking the next boundary; L-Finish publishes only an unchanged target
- L-Divert lets an in-flight step land, then reverts its acquired effects; never abort an accepted acquisition
- L-Leave stops discovery immediately; L-Unload waits for committed consumers, then runs inverses in LIFO order
- `target` uses currently ACTIVE provider identities; `committed` pins the old bindings through cleanup
- Ownership is a tree; dependencies are a separate graph. Child creation records retirement, not immediate removal
- Before a parent starts a later activation episode, its retired/drained children are reaped children-first to release old provision reservations
- Inherited declarations are materialized as effective child dependencies, so inherited capabilities are independently pinned during child cleanup
- Service operations are mediated by `Context::call`; the component-facing API does not return raw service Arcs
- Metadata is merged at invocation time; derived realm mappings are immutable, live metadata updates do not reload consumers

## Failure contract

- A returned acquisition error must be failure-atomic. Known successful subeffects are already owned by the runtime
- Startup error/panic rolls back known effects and latches Failed; explicit revision creates a fresh identity
- Cleanup error/panic latches Faulted, keeps committed dependencies and earlier receipts, and blocks unsafe provider release
- Failed FnOnce inverses are not automatically retried. Remaining receipts and the failed label are observable
- Observation timeout/caller cancellation never aborts accepted work. No asynchronous cleanup in Drop
- Explicit shutdown is mandatory before tearing down the embedding Tokio runtime; faulted cleanup cannot be reported as a clean shutdown
- Arbitrary operation inverses/commutativity are trusted semantic obligations, not Rust type proofs
- External emissions, native code unloading, untrusted-code isolation and configuration loaders are outside this crate's guarantee

## Implementation map

- `module.rs`, `effect.rs`: component factories, effect iterators and owned undo operations
- `key.rs`, `id.rs`, `coeffect.rs`: typed identity, realm resolution and live interception
- `context.rs`: mediated operation and child creation APIs
- `fiber.rs`: instance data and public status/blocker snapshots
- `runtime/state.rs`: target resolution, dependency graph, access checks and pure inspection
- `runtime/driver.rs`, `runtime/commands.rs`: transition scheduling, command handling and completion events
- `tests/`: deterministic concurrency scenarios and bounded property-based reference model
- `../example/src/main.rs`: executable listener removal/provider replacement demonstration (separate workspace member)

## Verification

Run from the repository root:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run -p example
```

Use Notify/channels/Barrier to establish test order. Timeouts bound observation only; never infer cleanup from elapsed time. Keep early tests in memory without external services. Test model equivalence only under finite, acyclic, failure-free, total-provision assumptions

Do not commit `target/` or session-local `.pi/` state. Keep this contract and user-facing API documentation consistent with implementation
