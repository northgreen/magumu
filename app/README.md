# next-agents application

A local multi-agent runtime and full-screen dispatch console

## Start offline

```sh
cargo run -p next-agents -- --memory
```

This starts the explicit offline demo model. Type a task to execute a real local directory-listing tool and see its result. It does not pretend to perform general model reasoning

Create a second agent with `/agent Auditor reviewer`, open F2 to assign tasks, and F3 to handle questions/authorization. F9 lists commands

For configuration with role-specific prompt files:

```sh
cargo run -p next-agents -- --config app/config.example.json
```

Default history lives in a per-workspace user-state JSONL journal. Use `--journal /path/session.jsonl` to select it, or `--memory` to avoid persistent state. A journal cannot be opened by two processes simultaneously

## Real model

Add an entry to the configuration's `models` array:

```json
{
  "name": "provider",
  "endpoint": "https://your-provider.example/v1/chat/completions",
  "model": "your-provider-model-id",
  "api_key_env": "AGENT_MODEL_KEY"
}
```

Set that environment variable outside the configuration, then create/switch agents to the configured model. The first configured model is selected for a newly created initial agent. Existing recovered agents retain their recorded model selection

The adapter implements OpenAI-compatible Chat Completions SSE, not every vendor protocol. Test the selected provider's tool/streaming support using a small read-only task before authorizing write/command tools. Automated verification uses local mock HTTP servers and does not call paid services

## Headless execution

```sh
cargo run -p next-agents -- --memory --headless --prompt "Inspect this workspace"
```

Prints a structured task result and exits. It does not auto-accept results or silently approve tools. Failed/cancelled/interrupted runs return a nonzero exit code. Authorization-required runs ask you to use the interactive TUI

## Configuration rules

Configuration is strict JSON, version 1. Unknown fields, duplicate roles/models/tools, missing prompts, invalid limits and unsupported tool-schema keywords are errors

Each role specifies exactly one of system_prompt or system_prompt_file. Relative prompt files resolve against the configuration file. TUI `/role ROLE.json` resolves against the role file. Role tool lists are exact allowlists; write/execute/manage flags impose additional limits

Available options:

```text
--config PATH
--workspace PATH
--journal PATH | --memory
--keys PATH
--headless
--prompt TEXT
--help
```

`keys.example.json` demonstrates semantic key remapping. `tools/greet.json` is a runtime-loadable Lua tool definition; the sample implementer role explicitly allows its name, but it only becomes visible after `/load app/tools/greet.json`

## Verification

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo build -p next-agents
python3 app/tests/pty_smoke.py
python3 app/tests/pty_approval.py
```

The PTY test operates a real terminal with two agents, Unicode bracketed paste, task execution/acceptance, resize and cancellation, and checks raw-mode/alternate-screen restoration on normal exit and panic

The approval PTY test uses a loopback HTTP model to request a file write, verifies no mutation occurs before approval, answers through the actual Inbox, then checks the file contents and model continuation

See [runtime contracts](../agent/README.md) and [TUI controls](../tui/README.md)
