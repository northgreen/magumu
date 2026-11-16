# Workspace

Cargo workspace (Rust 2024, resolver 3)

- `core/`: composition kernel library; package `core`, library `composition_core`. Read core/AGENTS.md before modifying kernel semantics
- `example/`: runnable consumer of the kernel using only its public API; package and binary `example`
- `compat/`: language-neutral definitions, local execution, values and callable handles; package composition_compat
- `compat-lua/`: embedded LuaJIT backend (vendored mlua, no send feature); package composition_lua
- Root `Cargo.toml`: member list, shared package metadata and dependency versions
- Root `Cargo.lock`: the single committed dependency resolution
- Root `target/`: shared generated build output, ignored by Git

Run commands from the repository root:

```sh
cargo run -p example
cargo run -p example --bin lua
cargo test --workspace
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
```

Do not introduce per-member lockfiles or duplicate the runnable example under core. Keep root README focused on usage, directory contracts in the corresponding AGENTS.md, and examples independent of private kernel modules
