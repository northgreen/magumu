# Agent execution and scheduling

Package `next_agent`, Rust 2024. Create/start inside a Tokio LocalSet; models, tools and Lua can hold Rc and other !Send objects

## Architecture

- `types.rs`: separate Agent/Session/Task/Run identities, task revision and execution lease, command/event/snapshot contracts
- `config.rs`: strict version-1 JSON config, role prompt files relative to config path, explicit allowed tools and permission flags
- `coordinator.rs`: bounded client command channel, single-writer business state and authority helpers
- `scheduler.rs`: queue/dependency scheduling, global/per-model limits and canonical workspace write exclusion
- `dispatch.rs`: user commands, task assignment/revisions, pause/cancel/handoff, mailbox and interaction responses
- `runner/worker.rs`: model/tool cycle outside coordinator, bounded model events, up to four declared-safe read tools in parallel, complete tool-call/result pairing even on cancellation
- `runner/engine.rs`: worker facts, request snapshots, context preparation, summary commit and final state transitions
- `runner/policy.rs`: live permission/ownership checks, approval/question requests, delegation ceilings and history access
- `model.rs`: demo/scripted models plus OpenAI-compatible HTTP SSE adapter; fragmented UTF-8 and tool JSON handling; wire-safe tool name mapping
- `model_limit.rs`: actual provider-request semaphore, including compression and requests that cross model changes
- `tools.rs`: versioned registrations, strict JSON Schema subset, workspace locks, built-in file/process tools; no implicit shell
- `schema.rs`: explicit supported JSON Schema 2020-12 subset. Unknown keywords are registration errors
- `context.rs`: conservative input budgeting, immutable original messages, complete tool-group compaction, source digests/revisions and raw-source chunk summaries
- `journal.rs`: exclusive-locked append-only JSONL business checkpoints, torn-final-line recovery, interrupted run marking, no automatic tool replay
- `workspace.rs`: canonical path boundaries and Git/Jujutsu worktree creation
- `lua.rs`: dynamic trusted Lua tools through existing compatibility loader and core call fibers; fresh state per call and call-scoped cleanup

## Invariants

Components provide capabilities; agents consume capabilities; tasks own execution rights; runs are individual attempts. Do not treat task cancellation as component retirement

Only coordinator mutates business state. Expected task revision rejects stale UI/agent commands. Handoff waits for old run to finish before incrementing task lease and assigning the new executor. Shutdown waits for accepted runs to collect in-flight effects

Model-visible tools are role/authority-filtered snapshots. Execution rechecks current role, delegation ceiling, task lease and registration generation after approval and workspace-lock waits. A same-named new registration cannot satisfy an old snapshot. Dynamic tools do not automatically enter any role allowlist

Delegate permissions cannot exceed the parent role or inherited ceiling. Role prompts guide behavior; actual read/write/execute/manage checks enforce capability boundaries. The public Client is a trusted user-control API, not an endpoint to hand directly to model-generated arbitrary commands

Original history is never replaced by compression. Preserve user messages verbatim, system/role prompts outside summaries, tool pairs atomically and authority from live state. Summarization has no tools; validate headings/source references and candidate budget before committing by context revision/digest. Summary correctness is not a formal guarantee; references permit recovery

Tool implementations must be failure-atomic or report partial effects. No automatic write retries. File patches compare exact expected contents. Managed workspace operations reject traversal/symlink escapes; these are cooperative in-process boundaries, not an OS sandbox against concurrent hostile filesystem mutation

Process execution requires explicit approval, uses program+args, bounds captured output and kills/reaps the process tree on cancellation (Unix process group; Windows taskkill). Tool output stays in data/events and never writes directly to TUI stdout

Lua tools are trusted pure transformations with explicit input/output host interfaces, not automatically granted filesystem/network APIs. BoundedLuaJit disables JIT, limits memory and installs a GLOBAL coroutine hook; ordinary set_hook does not cover mlua's async coroutines. These limits are not a hostile-code security sandbox

## Validation

`cargo test -p next_agent`, strict workspace Clippy and app PTY tests. Tests use scripted models and local loopback HTTP servers; no paid provider requests without explicit user configuration. Keep config strict and accurately document output limits, cooperative cancellation and recovery behavior
