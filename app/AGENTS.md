# Application assembly

Package/binary next-agents. main.rs owns current-thread Tokio + LocalSet, strict config loading, registered model adapters, built-in tool registration guards, journal recovery and TUI/headless selection

Default is an offline DemoModel, not an external request. Real HTTP endpoints and API-key environment-variable names must be explicitly configured. Never store literal API keys in examples, history or docs

Default state path is per canonical workspace under the user state directory (XDG_STATE_HOME, LOCALAPPDATA, HOME/.local/state). --journal overrides it; --memory disables disk persistence. These flags are mutually exclusive

Examples: config.example.json, roles/, prompts/, tools/greet.json and keys.example.json. Prompt paths resolve relative to their config/role file, not process cwd

Headless mode never silently approves permission requests. Return nonzero for failure/cancellation; always shutdown the engine on timeout or errors. TUI requires terminal IO, use --headless when redirected

Real terminal regression: cargo build -p next-agents && python3 app/tests/pty_smoke.py. The script creates temporary workspace/journal files, uses actual PTY paste/resize/key events, verifies recorded task state and terminal flags, and cleans up its temporary files/processes

python3 app/tests/pty_approval.py additionally runs a local HTTP model and drives the real Inbox to authorize a file mutation, verifying both the file contents and the resumed model request
