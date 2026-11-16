# composition_lua

Embedded **LuaJIT** backend for `composition_compat`, using mlua with `luajit`, `vendored` and `async` enabled. LuaJIT builds with the workspace; no external Lua process is launched. A working native C build toolchain is required

## Run Rust/Lua collaboration

```sh
cargo run -p example --bin lua
```

This example runs on one LocalSet owner thread:

- Rust provides logging and an event registry
- Lua provides a greeter that calls back into Rust
- Lua A and Rust B subscribe callbacks to the Rust event service
- Retiring Lua A removes only its subscription; B remains at epoch 1
- Replacing the Lua greeter reactivates B at epoch 2
- Shutdown leaves zero listeners and zero executor endpoints

The example's regression test runs under a multithreaded Tokio runtime but asserts callbacks still execute on the LocalSet owner, without worker-thread interpreter execution

## Register code at runtime

Create a shared `Interfaces`, declare versioned contracts, create a `Loader`, and register `LuaJit` as a backend:

```rust,ignore
loader.backend("luajit", composition_lua::LuaJit)?;
let component = loader.load(Definition {
    name: "greeter".into(),
    backend: "luajit".into(),
    source: source_from_agent,
    inject: vec![],
    provide: vec!["demo.greeter/v1".into()],
})?;
runtime.insert(component, View::default()).await?;
```

This is a typed Rust definition API, not a JSON configuration parser

A chunk must return an activation function:

```lua
return function(ctx)
    ctx:provide("demo.greeter/v1", function(name, caller)
        return "hello " .. name
    end)
    return function(cleanup)
        -- Optional inverse. Use this cleanup Context for dependency calls.
    end
end
```

Syntax is compiled during load without running guest top-level code. Each activation evaluates the source in a fresh LuaJIT state; state is not silently reused across provider revisions or dependency reactivation

## Guest API

- `ctx:call(interface, value)` calls a declared service
- `ctx:provide(interface, function)` publishes an endpoint declared in `provide`
- `ctx:invoke(handle, value)` invokes an explicitly supplied callable capability
- `ctx:epoch()` returns activation generation

Service/callback functions receive `(argument, caller_context)` and return `(output, optional_undo_function)`. Undo functions receive a cleanup Context. Lua functions passed as values become opaque callable handles; they are not serialized and never escape as raw pointers

Every exported Lua callable records its creating activation and pins that owner while executing. Retaining a handle does not make an old activation immortal: invoking it after that owner has unloaded or been replaced returns StaleActivation, even when the caller has a fresh valid Context

These methods cooperate with Lua coroutines through mlua async support. Ordinary Lua function syntax can call them; execution yields internally while waiting for the host

Host errors retain their typed compatibility/core error when propagated through callback frames. Lua language errors include their original message. Successful host subeffects are still rolled back if later Lua code fails

## Conversion rules

- nil → Null; booleans, UTF-8 strings and finite numbers map directly
- Host Null uses an opaque userdata sentinel so nested list/map entries are not lost as Lua nil holes
- Host integers outside ±(2^53−1) are rejected before LuaJIT double conversion; no silent truncation
- Host byte buffers use opaque userdata and round-trip exactly; non-UTF-8 Lua strings become Bytes
- Dense non-empty array tables map to List; empty/ordinary string-keyed tables map to Map
- Host lists carry a private list tag, preserving empty List round-trips
- Sparse/mixed tables, non-string map keys, cyclic/deep values, non-finite floats and unsupported userdata/threads are rejected
- Conversion nesting is limited to 64; opaque handles preserve callable identity

An operation that returned an inverse but an invalid output retains that inverse in core accounting before reporting the conversion error. Cleanup errors remain Faulted and prevent a clean executor close

## Trust boundary

This is trusted embedded code, not a sandbox. It does not impose an instruction budget or isolate native faults; infinite loops block the owner thread. LuaJIT's available standard libraries are not a permission boundary. External writes still require business compensation

The optional `BoundedLuaJit` profile disables JIT, sets a 16 MiB memory limit, removes IO/OS/package/debug/JIT globals and installs an instruction-count hook globally for mlua-created coroutines. Its instruction/wall-clock limit applies to a fresh state's lifetime. The agent tool host uses it with fresh state per call; a loop-interruption test verifies actual LuaJIT behavior. These cooperative limits do not turn the backend into a hostile-code sandbox or interrupt arbitrary blocking native C functions. The ordinary `LuaJit` profile retains its original full trusted-component semantics

The public interfaces use owned values and handles; arbitrary FFI structs and raw Rust objects are not automatically transferable. Additional languages implement the same Backend contract in their own packages
