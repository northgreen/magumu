#!/usr/bin/env python3
"""2026 isolated PTY regression for sidebar focus, buffer tabs and modal dimming."""

import argparse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import tempfile
import time
import threading
from unittest.mock import patch

from fixtures import semantic_pty_support as support


TAB = re.compile(r"([●○])\s+([^●○\n]+)")


def arguments():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--rounds", type=int, default=1, choices=range(1, 13))
    parser.add_argument("--buffer-action-prefix", default="ui.buffer")
    args = parser.parse_args()
    args.binary = args.binary.resolve(strict=True)
    if not os.access(args.binary, os.X_OK):
        parser.error(f"host is not executable: {args.binary}")
    return args


def settle(terminal):
    deadline = time.monotonic() + 0.18
    while time.monotonic() < deadline:
        terminal.pump()
    assert terminal.process.poll() is None, terminal.visible()


def click(terminal, x, y):
    terminal.send(f"\x1b[<0;{x + 1};{y + 1}M\x1b[<0;{x + 1};{y + 1}m")
    settle(terminal)


def find_text(terminal, text):
    for y in range(terminal.screen.lines):
        characters = [(char, x) for x in range(terminal.screen.columns)
                      for char in terminal.screen.buffer[y][x].data]
        row = "".join(char for char, _ in characters)
        if text in row:
            return characters[row.index(text)][1], y
    raise AssertionError((f"missing visible anchor: {text}", terminal.visible()))


def tab_state(terminal):
    rows = [
        line
        for line in terminal.visible().splitlines()
        if "Tasks" in line and "Inbox" in line and "Runtime" in line
    ]
    assert len(rows) == 1, ("expected one main buffer-tab row", rows)
    main_row = rows[0].split("│", 2)[1]
    tabs = [(mark, title.strip()) for mark, title in TAB.findall(main_row)]
    assert len(tabs) == 4, ("buffer tabs accumulated", tabs)
    assert [title for _, title in tabs[1:]] == ["Tasks", "Inbox", "Runtime"], tabs
    assert sum(mark == "●" for mark, _ in tabs) == 1, tabs
    return tabs


def selected(terminal, index):
    terminal.until(
        lambda: tab_state(terminal)[index][0] == "●",
        f"main window buffer slot {index + 1}",
        timeout=8,
    )


def exercise_sidebar(terminal):
    terminal.send("\x1b")
    settle(terminal)
    title_x, title_y = find_text(terminal, "Agents")
    tabs_before = tab_state(terminal)
    for target in ("title", "blank"):
        if target == "title":
            click(terminal, title_x + 1, title_y)
        else:
            # The sidebar occupies the columns to the left of the main tabs.
            main_x, _ = find_text(terminal, "●")
            x = min(3, main_x - 1)
            candidates = [
                y
                for y in range(title_y + 2, terminal.screen.lines // 2)
                if all(
                    (terminal.screen.buffer[y][col].data or " ").isspace()
                    for col in range(1, main_x - 1)
                )
            ]
            assert x >= 1 and candidates, (
                "missing sidebar blank area",
                terminal.visible(),
            )
            click(terminal, x, candidates[-1])
        terminal.send("/")
        terminal.wait_text("搜索：")
        assert tab_state(terminal) == tabs_before
        terminal.send("\x1b")
        settle(terminal)
        assert "搜索：" not in terminal.visible(), terminal.visible()
        print(f"PASS: sidebar {target} click focuses search", flush=True)


def exercise_tabs(terminal, rounds):
    titles = [title for _, title in tab_state(terminal)]
    for iteration in range(rounds):
        for index in (1, 2, 3, 0):
            title = titles[index]
            # Resolve cells again after every repaint; never cache hit rectangles.
            if index == 0:
                x, y = find_text(terminal, "○ " + title)
                x += 2
            else:
                x, y = find_text(terminal, title)
            click(terminal, x + 1, y)
            selected(terminal, index)
            assert [title for _, title in tab_state(terminal)] == titles
        print(f"PASS: mouse buffer tabs {iteration + 1}/{rounds}; count=4", flush=True)
    for slot in range(1, 10):
        terminal.send("\x17" + str(slot))
        settle(terminal)
        selected(terminal, min(slot, 4) - 1)
        if slot > 4:
            terminal.wait_text("InvalidTransition")
        assert [title for _, title in tab_state(terminal)] == titles
    print("PASS: independent ui.buffer slots 1..9; count=4", flush=True)


def rgb(value):
    if len(value) == 6 and all(char in "0123456789abcdefABCDEF" for char in value):
        return tuple(int(value[offset : offset + 2], 16) for offset in (0, 2, 4))
    return None


def dimmed(before, after):
    original, current = rgb(before), rgb(after)
    if original is None or current is None:
        return False
    return (
        all(new <= old for old, new in zip(original, current)) and current != original
    )


def cells(terminal):
    return {
        (x, y): terminal.screen.buffer[y][x]
        for y in range(terminal.screen.lines)
        for x in range(terminal.screen.columns)
    }


def exercise_modal(terminal):
    terminal.send("\x17i")
    settle(terminal)
    terminal.submit("/group create")
    terminal.wait_text("投递预算")
    settle(terminal)
    overlay = cells(terminal)
    assert "MAGUMU" in terminal.visible(), "modal lost underlying page text"
    terminal.send("\x1b")
    terminal.until(lambda: "投递预算" not in terminal.visible(), "cancel group modal")
    settle(terminal)
    restored = cells(terminal)
    # Only compare visible unchanged cells outside the centered 76-column modal.
    outside = [point for point in restored if point[0] < 40 or point[0] >= 120]
    text = [
        point
        for point in outside
        if restored[point].data.strip()
        and overlay[point].data == restored[point].data
        and dimmed(restored[point].fg, overlay[point].fg)
    ]
    background = [
        point
        for point in outside
        if overlay[point].data == restored[point].data
        and dimmed(restored[point].bg, overlay[point].bg)
    ]
    assert text, ("no dimmed background text cells", terminal.visible())
    assert background, ("no dimmed background color cells", terminal.visible())
    # Reopen and cancel to prove dimming is reversible with the same cell values.
    terminal.submit("/group create")
    terminal.wait_text("投递预算")
    settle(terminal)
    repeated = cells(terminal)
    for point in (text[0], background[0]):
        assert repeated[point] == overlay[point], ("modal style drift", point)
    terminal.send("\x1b")
    terminal.until(lambda: "投递预算" not in terminal.visible(), "second modal cancel")
    settle(terminal)
    final = cells(terminal)
    for point in (text[0], background[0]):
        assert final[point] == restored[point], ("modal style not restored", point)
    print(
        f"PASS: modal retains text; dim fg={len(text)} bg={len(background)}; cancel restores cells",
        flush=True,
    )


def main():
    args = arguments()
    with tempfile.TemporaryDirectory(prefix="magumu-buffer-tabs-") as directory:
        root = Path(directory)
        project = root / "project"
        project.mkdir()
        keys = root / "keys.json"
        keys.write_text(
            json.dumps(
                {
                    "global": [
                        {
                            "keys": ["Ctrl+w", str(slot)],
                            "action": f"{args.buffer_action_prefix}.{slot}",
                        }
                        for slot in range(1, 10)
                    ]
                }
            ),
            encoding="utf-8",
        )
        requests = []

        class Handler(BaseHTTPRequestHandler):
            def do_POST(self):
                requests.append(self.path)
                self.send_error(503, "UI-only fixture received a model request")

            def log_message(self, *_):
                pass

        server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        worker = threading.Thread(target=server.serve_forever, daemon=True)
        worker.start()
        config = {
            "default_model": "local/model",
            "roles": [{"name": "fixture", "system_prompt": "PTY buffer tabs", "tools": []}],
            "providers": [{
                "name": "local",
                "adapter": "openai-chat-completions",
                "endpoint": f"http://127.0.0.1:{server.server_port}/v1/chat/completions",
                "models": [{"model": "model", "context_length": 131072}],
            }],
        }
        original_popen = support.subprocess.Popen

        def launch(command, **kwargs):
            return original_popen([*command, "--keys", str(keys)], **kwargs)

        terminal = None
        print(f"WAIT: isolated real PTY startup; host={args.binary}", flush=True)
        try:
            with patch.object(support.subprocess, "Popen", launch):
                terminal = support.Terminal(
                    root, project, args.binary, config
                )
            terminal.until(
                lambda: all(
                    label in terminal.visible()
                    for label in ("MAGUMU", "Tasks", "Inbox", "Runtime")
                ),
                "initial main window",
            )
            settle(terminal)
            exercise_sidebar(terminal)
            exercise_tabs(terminal, args.rounds)
            exercise_modal(terminal)
            snapshot = terminal.snapshot()
            assert snapshot is not None, "missing journal snapshot"
            assert not snapshot.get("runs"), "UI interaction submitted a model run"
            terminal.close()
            assert not requests, ("unexpected model HTTP requests", requests)
            print(
                "PASS: zero model runs/HTTP; clean shutdown and terminal restoration",
                flush=True,
            )
        finally:
            if terminal is not None:
                terminal.dispose()
            server.shutdown()
            server.server_close()
            worker.join(timeout=3)


if __name__ == "__main__":
    main()
