# next_tui

Full-screen Ratatui/Crossterm dispatch console for multiple local agents

```sh
cargo run -p next-agents -- --memory
```

The left rail selects an agent; the main workspace switches between conversation, task scheduling, shared Inbox and runtime capabilities. Each agent keeps its own input draft, history, scroll position and unread count. Background agents do not steal focus

## Controls

| Key | Action |
|---|---|
| F1 / F2 / F3 / F4 | Agents / Tasks / Inbox / Runtime |
| Alt+Up / Alt+Down | Switch selected agent |
| Enter / Alt+Enter | Submit / newline |
| Tab | Complete command or `@relative/path` |
| Up / Down | Multiline cursor movement, otherwise input history |
| PageUp / PageDown | Conversation/detail scroll; live output follows bottom until scrolling away |
| F5 / F6 / F7 / F8 | Tool records / latest file diff / summaries / prompt snapshots |
| F9 | Command palette/reference |
| Esc | Close detail panel |
| Ctrl+C | Clear nonempty draft; otherwise cancel focused agent's current run |
| Ctrl+D | Shutdown and exit |

Bracketed paste inserts literal multiline content without sending. The input viewport follows the cursor. `@path` attaches a UTF-8 workspace file, up to 64 KiB each / 128 KiB total; file paths are checked against the focused workspace

## Scheduling commands

```text
/agent Auditor reviewer demo /path/to/workspace
/task Implement a feature | Tests pass and behavior is verified
/taskdep 3 Review the completed implementation
/assign 3 2
/pause 3
/resume 3
/cancel 3
/handoff 3 5
/accept 3
/rework 3 Add a regression test
/stop 2
/start 2
/worktree /path/to/new-workspace
```

Plain text creates a task and queues it for the focused agent. `/task` creates an unassigned task. Task commands include the observed revision and report conflicts instead of overwriting another actor's changes. `/worktree` creates a Git/Jujutsu workspace; it does not merge results

In Tasks, Up/Down selects a task; a/p/r/x accepts, pauses, resumes or cancels the selection. Completion and user acceptance are separate states

## Interaction and capabilities

```text
/answer 12 allow
/answer 12 deny
/answer 13 Additional requirements
/send 5 Please inspect the latest change
/model provider-name
/role app/roles/reviewer.json
/load app/tools/greet.json
/unload lua.greet
/compress
/rebuild
```

Inbox y/n answers approvals; free-form questions use `/answer`. Requests display agent/task identities and exact arguments. Late answers to cancelled/expired requests are rejected

Role changes affect future prompts and live tool permission checks. A new tool appears only for roles that explicitly allow it. F4 lists tool generations and permissions; Lua core fibers/blockers are visible while they exist. F8 shows role rules and actual recorded prompt/tool snapshots. F7 shows compression ranges/digests without deleting the visible original conversation

Tool cards distinguish running/completed/cancelled/failed outcomes. F5 shows arguments, bounded progress and complete recorded adapter results. F6 compares expected and replacement contents of the latest file patch; it is a before/after display, not a VCS merge operation

## Custom keys

```json
{"Ctrl+j":"newline","F10":"quit","Ctrl+p":"palette"}
```

```sh
cargo run -p next-agents -- --keys app/keys.example.json
```

Supported semantic actions: send, newline, cancel, quit, agents, tasks, inbox, runtime, palette. Physical keys support Ctrl/Alt/Shift modifiers, a single character, Enter/Tab/Esc, and F keys. Unknown actions or invalid keys are configuration errors

## Rendering and terminal guarantees

Text/code/diff use restrained semantic colors; labels remain readable without interpreting color. Model events are coalesced and drawing is capped at 30Hz. Commands run asynchronously, so a slow worktree operation does not block keyboard handling. Narrow terminals show an explicit resize message

Normal exit waits for command requests and agent shutdown before restoring the terminal. A panic hook and RAII guard restore raw mode, paste mode, alternate screen and cursor on error/panic paths

Automated tests include Ratatui buffer rendering, Unicode editor behavior, strict key maps and a real Linux PTY test for multiple agents, paste, task acceptance, resize, cancellation and panic restoration
