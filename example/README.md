# example

A runnable Rust application using `composition_core` through a workspace path dependency

From the repository root:

```sh
cargo run -p example
```

The application:

1. Creates a provider for an in-memory event registry
2. Loads consumers A and B, each registering its own callback through a typed operation
3. Dispatches an event to both callbacks
4. Retires A and confirms B still receives events without reactivation
5. Replaces the provider and confirms B reactivates against the new binding
6. Shuts down and confirms that no listeners remain

The output includes:

```text
after removing A: 1 real listener remains, B epoch=1
after provider replacement: B epoch=2
after shutdown: 0 real listeners
```

Assertions check callback counts and activation identity. See [`src/main.rs`](src/main.rs) for the complete service, operation, activation and runtime wiring, and the [kernel guide](../core/README.md) for API contracts

## Rust and embedded LuaJIT on one thread

```sh
cargo run -p example --bin lua
```

[`src/bin/lua.rs`](src/bin/lua.rs) registers Rust logging/events services and loads [`lua/greeter.lua`](lua/greeter.lua) and [`lua/listener.lua`](lua/listener.lua) at runtime through the language-neutral Loader. Rust invokes the Lua greeter, Lua calls Rust logging, and Rust/Lua listeners cooperate through one event service

The example asserts exact thread identity, selective Lua listener removal (Rust B stays at epoch 1), Lua provider replacement (B advances to epoch 2), and zero listeners/endpoints after shutdown. It uses a single-thread Tokio entrypoint; its automated regression also runs with a multithreaded runtime to verify LocalSet confinement

LuaJIT is built from vendored sources; a native C build toolchain is required, but no Lua executable or separate worker process is launched. See the [Lua backend guide](../compat-lua/README.md) for guest APIs and conversion rules
