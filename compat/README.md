# composition_compat

Language-independent component contracts and a thread-bound execution adapter for `composition_core`

The kernel still owns dependency resolution, activation epochs, resource accounting and unload order. The compatibility layer owns language factories, callable handles and non-Send inverses on a Tokio `LocalSet`. It does not require a worker thread, subprocess or serialized RPC

## Execution model

Create `Runtime::new_local()` and `LocalExecutor::new()` inside the same `LocalSet`. The core uses Send-capable proxy identities; the executor stores real closures, interpreter objects and undo closures in `Rc`-owned local tables. Nothing marks interpreter objects Send or moves them to a Tokio worker

Each invocation is scheduled cooperatively on that thread. The dispatcher continues accepting calls while a guest awaits a host operation, so Rust → guest → Rust calls do not deadlock the dispatcher. Blocking guest code still blocks the owner thread

## Contracts

- `Definition`: owned name, backend identifier, source, injected interfaces and provided interfaces
- `Interfaces`: shared versioned interface identity registry; declare names such as `demo.events/v1` before loading definitions
- `Backend::load`: compiles/loads a definition and returns a factory Endpoint; each factory invocation creates a fresh activation
- `Loader::backend`: register an embedded interpreter, FFI adapter or another execution implementation
- `Loader::load`: create a normal core Component at runtime, without rebuilding the host
- `Loader::native`: expose Rust factories capturing `Rc` and other thread-bound objects through the same component contract
- `GuestContext::call/provide/invoke`: mediated service operations, publication and explicit callback capabilities
- `Effect`: successful result plus an optional local inverse; `Effect::failed` retains an inverse when output translation failed after acquisition
- `TaskHandle`: cooperative cancellation and repeatable result observation; cancelled waiters do not abort its local task
- `StreamHandle` / `StreamSender`: bounded Value stream, backpressure and explicit close; close takes priority over further writes/reads

Interface versions are explicit nominal identities. This version validates registration, duplicate declarations and known interface names; it does not implement a structural schema language. A host must agree on each interface's request/response Value contract with its backends

## Values and handles

`Value` contains Null, Bool, Integer(i64), Float(f64), String, Bytes, List, string-keyed Map and callable Handle. In-process calls pass owned values/handles, not JSON strings or language object pointers

An Endpoint is a reference-counted opaque capability. Its closure remains in the owner's table. The last handle queues release; active invocations retain the closure until they complete. Endpoints are callable only through a GuestContext, so the core owns accepted acquisitions and records undo before returning their result

Backends bind exported callables to their creating activation. `GuestContext::pin_installed` obtains an in-flight core lease, preventing that owner from finishing unload during the call. LuaJIT uses this for every exported function and rejects a retained handle after its owner's epoch ends. Native adapters exporting owner-bound handles should follow the same rule; executor-level endpoints themselves are host capabilities without an implicit component owner

A service handler receives the **caller's** GuestContext. This is explicit delegation of that caller's declared capabilities, not automatic access to the provider's dependencies. Callback invocation similarly uses the invoking component's accounting scope. Do not hand handles to consumers that should not have that capability

## Cleanup and cancellation

Local inverses accept a fresh cleanup GuestContext, retaining the interface registry and original committed dependencies. They can capture interpreter functions and Rc resources

Cancelling a caller or timing out settle never drops an accepted local acquisition. Output translation errors are delivered inside the recorded core effect, preserving cleanup responsibility before the error reaches the guest

Always:

1. Await composition runtime shutdown
2. Await executor close
3. Exit the LocalSet / embedding Tokio runtime

`close` rejects active work, outstanding inverses and failed cleanup with `ResidualEffects`. It clears callable tables only after safe shutdown. It is not a force-recovery mechanism for a faulted interpreter. Definitions/handles become unusable after close

Host/guest callbacks must be cooperative and failure-atomic on returned errors, or register successful subeffects via Context before failing. Arbitrary foreign writes, native crashes and external emissions are outside recovery guarantees

## Example

```sh
cargo run -p example --bin lua
cargo test -p composition_compat
```

See [the LuaJIT backend](../compat-lua/README.md) and [the collaboration example](../example/src/bin/lua.rs)
