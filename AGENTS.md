# Workspace

Cargo workspace (Rust 2024, resolver 3)

- `core/`: composition kernel library; package `core`, library `composition_core`. Read core/AGENTS.md before modifying kernel semantics
- `example/`: runnable consumer of the kernel using only its public API; package and binary `example`
- `compat/`: language-neutral definitions, local execution, values and callable handles; package composition_compat
- `compat-lua/`: embedded LuaJIT backend (vendored mlua, no send feature); package composition_lua
- `agent/`: roles, model/tool loop, context, journal and multi-agent coordinator; package next_agent. Read agent/AGENTS.md for authority and recovery invariants
- `tui/`: Ratatui/Crossterm full-screen dispatch client; package next_tui
- `app/`: executable next-agents, strict config/examples and real PTY regression
- Root `Cargo.toml`: member list, shared package metadata and dependency versions
- Root `Cargo.lock`: the single committed dependency resolution
- Root `target/`: shared generated build output, ignored by Git

Run commands from the repository root:

```sh
cargo run -p example
cargo run -p example --bin lua
cargo run -p next-agents -- --memory
cargo test --workspace
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo build -p next-agents
python3 app/tests/pty_smoke.py
python3 app/tests/pty_approval.py
```

Do not introduce per-member lockfiles or duplicate the runnable example under core. Keep root README focused on usage, directory contracts in the corresponding AGENTS.md, and examples independent of private kernel modules

Development/test profiles disable debug symbols and incremental compilation to bound disk usage on the current workspace. Do not silently re-enable multi-gigabyte caches

User-facing configuration is strict JSON version 1. Real-model tests use local loopback servers; do not make paid provider requests or store API key values in committed configuration. Journals default outside the project under the user state directory and are exclusive-locked
