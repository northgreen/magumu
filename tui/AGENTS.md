# Multi-agent TUI

Package next_tui, Ratatui 0.30 / Crossterm 0.29, full-screen client of next_agent::Client. All UI and guest execution cooperate on one LocalSet; no interpreter is moved to a rendering thread

- lib.rs: terminal lifecycle, bounded asynchronous command submission, input/events/tick loop and key actions
- state.rs: UI projection, per-agent drafts/history/scroll/unread, checked slash commands and file attachments
- editor.rs: UTF-8/grapheme-aware editor and multiline cursor motion
- render.rs: agent/task/inbox/runtime views, tool/diff/summary/prompt details, semantic Markdown/code styles and input viewport
- render/panels.rs: task, Inbox and runtime inspection panels
- bindings.rs: validated physical-key to semantic-action mapping

Subscribe before snapshot and refresh on event gaps. Coalesce events and repaint at most 30Hz. UI state never declares business success optimistically. Ctrl+C with an empty editor uses CancelCurrent so cancellation does not depend on a stale UI snapshot of agent.current

All model/tool output is data. Do not print it directly to the terminal. Validate attachments through workspace path resolution and size bounds. Background agents update badges rather than changing focus. Each agent retains its own editor and conversation scroll

Normal and panic paths restore raw mode, bracketed paste, alternate screen and cursor. Debug-only NEXT_AGENTS_TEST_PANIC exists solely for the real PTY restoration regression. Do not enable it in release behavior

Verify buffer/editor/binding tests with cargo test -p next_tui, and real terminal behavior with cargo build -p next-agents followed by python3 app/tests/pty_smoke.py. PTY tests currently target Unix/Linux; do not claim Windows PTY verification without running it

python3 app/tests/pty_approval.py checks local model streaming -> Inbox approval -> actual workspace mutation -> model continuation in a real terminal. Never render model/mail/tool control characters as raw terminal escape sequences
