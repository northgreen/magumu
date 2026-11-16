# next-agents

Rust agent infrastructure with a dynamic composition kernel in [`core/`](core/README.md)

The kernel runs trusted in-process components, tracks reversible effects, and coordinates dependency-aware activation, retirement and replacement without restarting unrelated components

```sh
cargo run -p example
cargo run -p example --bin lua
cargo test --workspace
```

See the [kernel guide](core/README.md) for the component API, isolation realms, runtime interception, and recovery guarantees

The [example application](example/README.md) demonstrates selective listener removal, provider replacement and clean shutdown

The [language compatibility layer](compat/README.md) supports runtime component definitions and thread-bound language backends. The [LuaJIT backend](compat-lua/README.md) embeds Lua directly; the Lua example demonstrates Rust/Lua callbacks, service calls and resource cleanup on one thread, without subprocesses
