# Embedded LuaJIT backend

Package `composition_lua`; mlua features luajit + vendored + async, intentionally WITHOUT send

- `src/lib.rs`: LuaJit Backend, fresh per-activation state, Lua Context userdata
- `src/value.rs`: bounded value conversion, callable handles, local inverses
- `tests/lifecycle.rs`: syntax/definition errors, failed activation rollback, output conversion failure with undo, cleanup Faulted pinning, revision/fresh interpreter, stale contexts, nominal interface validation and numeric/container round-trip behavior

Lua chunks return an activation function; service functions take (argument, caller_context) and return (output, optional_inverse); inverses take cleanup_context. Never retain an old activation Context as a substitute for the supplied cleanup Context

Do not enable mlua send or put interpreters on worker threads. All interpreter access occurs in the compatibility LocalExecutor's LocalSet. Preserve host errors through Lua callback frames

Output conversion must not discard a returned inverse. Return Effect with a failed result and retained inverse so the core can register it before the caller sees the failure

This backend is not a sandbox or preemptive scheduler. Document number precision and nil/container handling accurately. Workspace dependencies and native LuaJIT resolution belong in root Cargo.toml/Cargo.lock

Verify with cargo test -p composition_lua, cargo run -p example --bin lua, and strict workspace Clippy

BoundedLuaJit is a separate trusted tool profile: JIT disabled, memory capped, dangerous globals removed and global instruction hooks inherited by mlua async coroutines. Do not replace set_global_hook with set_hook: the latter only affects the current Lua thread. The coroutine library remains present because mlua async machinery requires it. Per-state deadline/count is not automatically renewed for a long-lived component
