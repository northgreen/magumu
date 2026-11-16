# next-agents

A Rust multi-agent runtime with a full-screen terminal dispatch console, role-specific prompts/tools, and dynamically loadable embedded Lua components

## Run

```sh
# Offline demo — no API key or network needed
cargo run -p next-agents -- --memory

# Role-specific prompt files, persistent workspace history
cargo run -p next-agents -- --config app/config.example.json

# Headless smoke test
cargo run -p next-agents -- --memory --headless --prompt "Inspect this workspace"
```

The default demo model exercises the real execution/tool pipeline; configure an HTTP model for actual reasoning. See the [application guide](app/README.md) for provider configuration and recovery

## Multi-agent operation

- Create agents with separate roles, models, sessions and workspaces
- Create, assign, queue, pause, cancel and hand off tasks from the TUI
- Review results before accepting them; send findings back for rework
- Handle all agents' approvals/questions in a shared Inbox
- Restrict both model-visible tools and actual execution permissions by role
- Retain original history while compacting model context with source references
- Register trusted Lua tools at runtime without starting another process or moving interpreter objects to worker threads

TUI: F1 Agents, F2 Tasks, F3 Inbox, F4 Runtime, F9 commands. Type a task for the selected agent; use `/agent Auditor reviewer` to add a read-only agent. Ctrl+D shuts down and restores the terminal

Guides: [agent runtime](agent/README.md) · [TUI](tui/README.md) · [composition kernel](core/README.md) · [language compatibility](compat/README.md) · [LuaJIT](compat-lua/README.md)

## Composition examples

```sh
cargo run -p example
cargo run -p example --bin lua
```

These demonstrate selective listener cleanup, provider replacement, and Rust → LuaJIT → Rust cooperation on one thread

## Validate

```sh
cargo test --workspace
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo build -p next-agents
python3 app/tests/pty_smoke.py
python3 app/tests/pty_approval.py
```

Tests use scripted models, in-memory services and local HTTP servers; no paid-model requests are made. LuaJIT is built from vendored sources and requires a native C build toolchain. Rust 1.90+ is supported by the checked toolchain

Components and tools run trusted code; this is not an OS security sandbox. File/command permissions apply to managed host capabilities, and external side effects require their own recovery contracts
