# next_agent

Local multi-agent execution, role-scoped tools and task scheduling for next-agents

The runtime separates agent identity, conversation session, task ownership and execution attempts. It runs in Tokio's `LocalSet`, alongside the composition kernel and embedded LuaJIT

## Run it

```sh
cargo run -p next-agents -- --memory
cargo run -p next-agents -- --memory --headless --prompt "Inspect this workspace"
cargo run -p next-agents -- --config app/config.example.json
```

Without a configured HTTP model, the application uses an offline demo that calls `fs.list` and reports the actual result. It is a test/demo execution adapter, not a reasoning model

## Runtime API

```rust,ignore
let tools = Tools::default();
let registrations = tools.builtins()?; // retain registrations while available
let client = start(config, models, tools, journal, recovered_snapshot)?;
let events = client.subscribe();
let snapshot = client.snapshot().await?;
let agent = client.command(Command::CreateAgent {
    name: "Auditor".into(), role: "reviewer".into(), model: "demo".into(),
    workspace: working_directory,
}).await?;
// CreateTask, Assign, Pause, Resume, Cancel, Handoff, Accept, Rework, Send...
client.shutdown().await?;
```

Create the runtime inside a LocalSet. Client commands and subscriptions are bounded; subscribe before reading the initial snapshot, then ignore events at or below its sequence. A lagged receiver resnapshots. State is authoritative in one coordinator; the UI never decides task completion locally

## Agents, tasks and runs

- A role defines a system prompt, exact tool allowlist, and read/write/execute/manage permissions
- An agent instance chooses a role, model, canonical workspace and independent session
- A task has a goal, acceptance text, optional parent/dependencies, assigned agent, revision and execution lease
- A run records an attempt, model-request prompt/tool snapshots, text, usage and terminal result

One agent runs one foreground task at a time. Different agents run concurrently up to global/per-model limits. Overlapping canonical workspace roots are mutually exclusive whenever either role can write. Read-only roles can share a tree

Tasks move from Unassigned to Queued/Blocked, Running, then AwaitingReview. Completion requires explicit acceptance; rework creates another attempt. Pause/cancel/handoff requests wait for in-flight work to return. Handoff transfers ownership only after the old run stops. Old interactions cannot apply to a later execution lease

Pause ends the current attempt cooperatively. Resume starts a new attempt with the recorded conversation and tool results; it does not resurrect an arbitrary suspended native stack or automatically replay tool operations. A later explicit cancel overrides pending pause/handoff intent

Mailbox messages are structured and included as data in the recipient's next model context. Delegated tasks inherit tool and execution-permission ceilings. The host Client is trusted user control; model tools cannot invent sender identities or arbitrary management commands

`create_worktree` / TUI `/worktree` create Git or Jujutsu workspaces without resetting existing files. Task completion does not merge code. Use a separate workspace path when creating the implementing agent, then review/merge through normal VCS operations

## Tools

Built-in tools:

| Tool | Behavior |
|---|---|
| `fs.read` | UTF-8 file, up to 1 MiB |
| `fs.list` | Sorted directory entries, up to 4096 |
| `fs.search` | Literal search, up to 200 matches / 10000 visited entries; skips VCS/build directories and symlinks |
| `fs.patch` | Replace complete file contents only when exact expected contents match |
| `process.exec` | Explicit program + arguments, no implicit shell; always requires approval |
| `agent.send` | Send a correlated agent message |
| `agent.delegate` | Create/assign a child task subject to inherited authority |
| `agent.create` / `agent.handoff` | Approved creation/ownership transfer without widening the caller role |
| `component.list` | Inspect registered tool definitions and generations |
| `component.load` / `component.retire` | Approved dynamic Lua-tool registration/retirement |
| `agent.ask` | Wait for a user answer |
| `history.read` | Bounded original message/tool-result retrieval with agent/task access checks |

Tool definitions carry strict input/output schemas, registration generations, permissions and parallelism. The supported JSON Schema 2020-12 subset is: type, description, properties, required, boolean additionalProperties, items, enum, minimum/maximum, minLength/maxLength, minItems/maxItems. `$schema` must name the 2020-12 dialect. Unknown keywords are rejected rather than ignored

Tool names use at most 31 ASCII letters/digits/dot/underscore/hyphen characters, allowing collision-free encoding within provider function-name limits. The host reserves agent.*, component.* and history.read. In this explicit schema subset, integer fields require a JSON integer representation; fractional/exponent float encodings are not coerced into IDs

Only the effective role's tools appear in a model request. Execution rechecks live role, delegation ceiling, task lease and tool generation after both user approval and workspace-lock waiting. Registering a new tool does not grant it to roles. Replacing a name produces a new generation; old snapshots are never silently redirected

Up to four tools execute together only when the entire batch declares parallel-safe read operations. Other batches execute serially. Nonparallel tools share canonical workspace locks

Tool output is recorded independently from model presentation. Outputs over 8 KiB become a bounded preview with a `(run, call)` history reference. File/process adapters impose their own limits; process stdout/stderr capture is capped at 256 KiB each with explicit truncation. Progress is bounded and may coalesce/drop intermediate chunks; final results are retained

Process cancellation kills and reaps the process tree (Unix process groups; Windows taskkill). A cancelled operation does not imply already-written files or external effects were reversed. No automatic write retries are attempted

Nonzero process exits are CommandFailed errors with bounded stdout/stderr and exit status. Native tool panics and possibly partial file writes report PartialEffects so they cannot be mistaken for safely unexecuted operations

## Lua tools

Load a strict JSON definition using `/load app/tools/greet.json`, or configure `lua_tools`. Source returns `function(arguments, context)` and produces a JSON-compatible result

The host uses the existing compatibility loader, a fresh LuaJIT state and call-scoped core fibers. Input/output are explicit owned values. Cleanup runs at call end rather than accumulating until an agent exits

Tool Lua disables JIT, uses a 16 MiB memory limit and global coroutine instruction hooks (2 million instructions / 2-second state lifetime budget). Filesystem, OS, package, debug and JIT globals are removed from this tool profile; output must go through results rather than print. These are cooperative trusted-code limits, not an isolation guarantee against hostile native code or arbitrary blocking C functions

The generic Lua backend remains available separately for full cooperative component APIs. The initial agent Lua-tool profile deliberately exposes only input/output services, not implicit shell/filesystem permissions

## Context compression

Original session messages remain intact. Each request reconstructs host/role rules, live task/permission state, visible tool snapshot, historical notes and recent original messages

Budgeting uses the model adapter's counter; the default is a conservative UTF-8 byte upper bound. Output reserve, tool schemas and a safety margin are deducted. Compaction triggers above 80% of the input budget. Permanent user messages are retained verbatim; an irreducible prompt that exceeds budget returns ContextBudgetExceeded

Compression selects an older closed prefix, preserving tool-call/result groups and four recent messages. It summarizes original source in bounded chunks, with tools disabled, required sections and checked source-message references. Candidate summaries retain source digest/range, generator and context revision. A failed/cancelled/oversized candidate does not replace the prior context version. The final rebuilt request is checked again before generation

Summaries are fallible notes, not authority. Task ownership, permissions and workspaces come from live state. `history.read` retrieves details. F7 shows summary provenance; F8 shows actual prompt/tool snapshots

`/rebuild` deactivates existing summaries for the next reconstruction without deleting them or the source history. New summaries can then be generated from original messages

## Model adapter

`HttpModel` supports OpenAI-compatible **Chat Completions SSE**, including fragmented UTF-8, incremental tool arguments, usage, protocol errors and cancellation. Tool names are mapped collision-free to provider-safe names on the wire

Configure an explicit full endpoint, provider model ID and optional environment variable name for the key. Keys are read from the environment and not stored in the journal. No vendor-specific Responses protocol is assumed

Tests run local loopback mock servers. Live paid-provider calls require user configuration and are not made by the test suite

## Persistence

The app defaults to a per-workspace journal under XDG_STATE_HOME, LOCALAPPDATA, or `~/.local/state/next-agents`. Use `--journal PATH` for an explicit file, or `--memory` for ephemeral operation

The JSONL journal is exclusively locked. Durable business checkpoints preserve original messages, task state, calls/results, approvals, summaries and request snapshots. Redundant older checkpoints are atomically compacted once the file exceeds 32 MiB; the latest checkpoint still contains complete retained business history

Recovery discards only a torn final line. Unfinished runs/tasks are marked Interrupted; previously queued tasks are Paused until explicit resume. Pending interactions expire. Tools are **never automatically replayed**. Completed/awaiting-review results remain inspectable. Recovered agents must reference configured roles/models and valid sessions

This is a local execution host, not a hostile-code sandbox or distributed scheduler. External tool effects need their own idempotency/compensation, and VCS merges remain explicit
