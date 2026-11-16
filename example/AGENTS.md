# Example application

Standalone executable workspace member named `example`; depends on the `core` package as `composition_core`

`src/main.rs` demonstrates typed service operations, reversible listener registration, selective retirement, provider revision and explicit shutdown. Use only public kernel APIs; keep the example self-contained and free of network/database dependencies

Run `cargo run -p example` from the workspace root. The application must assert real callback counts, unchanged B epoch after retiring A, a new B epoch after provider replacement, and zero listeners after shutdown

Shared versions and dependencies belong in the root Cargo.toml; do not add a member-local Cargo.lock

`src/bin/lua.rs` is the Rust/LuaJIT cooperation example, with scripts in `lua/`. Run cargo run -p example --bin lua. It uses Runtime::new_local and a compatibility LocalExecutor within one LocalSet; native callbacks capture Rc values and assert owner thread identity. Keep the embedded LuaJIT (jit.version) assertion and zero-resource shutdown checks. The original example remains the default binary
