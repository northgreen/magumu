#!/usr/bin/env python3
"""真实 PTY 验证窗口分割、共享编辑、浮动、Tab、模态与焦点恢复"""

import fcntl
import json
import os
from pathlib import Path
import pty
import pyte
import re
import select
import signal
import struct
import subprocess
import tempfile
import termios
import time

ROOT = Path(__file__).resolve().parents[2]


def main():
    """经真实按键/鼠标验证共享草稿与窗口焦点，finally回收PTY及宿主。"""
    with tempfile.TemporaryDirectory(
        prefix="magumu-windows-"
    ) as directory:
        root = Path(directory)
        # 窗口操作零模型请求；显式空Provider配置隔离用户全局连接与凭据。
        config = root / "config.json"
        config.write_text(json.dumps({
            "roles": [{"name": "reviewer", "system_prompt": "test", "tools": []}],
            "providers": [],
        }))
        journal = root / "history.jsonl"
        logs = root / "logs"
        master, slave = pty.openpty()
        original = termios.tcgetattr(slave)
        fcntl.ioctl(
            slave, termios.TIOCSWINSZ, struct.pack("HHHH", 30, 120, 0, 0)
        )

        def setup():
            os.setsid()
            fcntl.ioctl(0, termios.TIOCSCTTY, 0)

        process = subprocess.Popen(
            [
                os.environ.get("MAGUMU_BIN", str(ROOT / "target/debug/magumu")),
                "--config",
                str(config),
                "--workspace",
                directory,
                "--journal",
                str(journal),
                "--log-dir",
                str(logs),
            ],
            stdin=slave,
            stdout=slave,
            stderr=slave,
            preexec_fn=setup,
            env={**os.environ, "TERM": "xterm-256color"},
        )
        output = bytearray()
        screen = pyte.Screen(120, 30)
        stream = pyte.ByteStream(screen)

        def events(name):
            path = logs / "diagnostic.jsonl"
            if not path.exists():
                return []
            result = []
            for line in path.read_bytes().splitlines():
                try:
                    fields = json.loads(line).get("fields", {})
                    if fields.get("event") == name:
                        result.append(fields)
                except json.JSONDecodeError:
                    pass
            return result

        def visible():
            return "\n".join(screen.display).encode()

        def until(check, label):
            deadline = time.monotonic() + 8
            while time.monotonic() < deadline:
                ready, _, _ = select.select([master], [], [], 0.03)
                if ready:
                    chunk = os.read(master, 65536)
                    output.extend(chunk)
                    stream.feed(chunk)
                if check():
                    return
                assert process.poll() is None, (label, output[-2000:])
            raise AssertionError((label, output[-4000:]))

        def send(text):
            os.write(master, text.encode())

        def window_key(key):
            send("\x17" + key)

        def settle():
            """接收候选异步投影，并让终端独立识别 Esc。"""
            deadline = time.monotonic() + 0.2
            while time.monotonic() < deadline:
                if select.select([master], [], [], 0.02)[0]:
                    chunk = os.read(master, 65536)
                    output.extend(chunk)
                    stream.feed(chunk)

        try:
            until(lambda: b"MAGUMU" in output, "initial frame")
            removed = [
                "/vsplit", "/split", "/float", "/close", "/tabnew",
                "/tabnext", "/tabprev", "/buffer", "/window", "/quit",
                "/agent-default",
            ]
            layout_events = [
                "tui_window_split", "tui_window_closed",
                "tui_window_mode_changed", "tui_tab_created",
                "tui_tab_selected",
            ]
            before = {name: len(events(name)) for name in layout_events}
            for command in removed:
                os.write(
                    master,
                    b"\x1b[200~" + command.encode() + b"\x1b[201~",
                )
                until(lambda: command.encode() in visible(), command)
                settle()
                # 精确词只在草稿中出现；合法 /buffers 可继续匹配 /buffer 前缀。
                exact = re.escape(command.encode()) + rb"(?![A-Za-z_-])"
                assert len(re.findall(exact, visible())) == 1, (
                    command, visible().decode()
                )
                # /buffer 可匹配合法的 /buffers；Esc 保留原文后明确提交。
                send("\x1b")
                settle()
                send("\r")
                error = f"命令不存在或已卸载：{command}".encode()
                until(lambda: error in visible(), "removed slash rejected")
                assert process.poll() is None
                assert before == {
                    name: len(events(name)) for name in layout_events
                }, command
            window_key("s")
            until(lambda: bool(events("tui_window_split")), "horizontal split")
            horizontal = events("tui_window_split")[-1]
            window_key("c")
            until(
                lambda: any(
                    e["window"] == horizontal["window"]
                    for e in events("tui_window_closed")
                ),
                "real close key",
            )
            split_count = len(events("tui_window_split"))
            window_key("v")
            until(
                lambda: len(events("tui_window_split")) > split_count,
                "vertical split",
            )
            split = events("tui_window_split")[-1]
            assert split["window"] != split["source"]
            output.clear()
            send("shared draft")
            until(
                lambda: visible().count(b"shared") >= 2,
                "shared text rendered in two windows",
            )
            window_key("f")
            until(
                lambda: any(
                    e["floating"] for e in events("tui_window_mode_changed")
                ),
                "float",
            )
            floating = events("tui_window_mode_changed")[-1]
            assert (
                floating["window"] == split["window"]
                and floating["buffer"] == split["buffer"]
            )
            # SGR 鼠标：先点未覆盖的平铺输入，再点最上层浮窗
            os.write(master, b"\x1b[<0;3;26M\x1b[<0;3;26m")
            until(
                lambda: events("tui_focus_changed")[-1]["window"]
                == split["source"],
                "mouse focuses tiled window",
            )
            os.write(master, b"\x1b[<0;60;15M\x1b[<0;60;15m")
            until(
                lambda: events("tui_focus_changed")[-1]["window"]
                == floating["window"],
                "mouse focuses top floating window",
            )
            send("\x1b")
            until(
                lambda: any(
                    e["window"] == floating["window"]
                    for e in events("tui_window_closed")
                ),
                "close floating view",
            )
            window_key("i")
            output.clear()
            window_key("t")
            until(lambda: bool(events("tui_tab_created")), "new tab")
            tab = events("tui_tab_created")[-1]
            assert (
                tab["buffer"] == split["buffer"]
            ), "new tab did not share source buffer"
            until(
                lambda: b"shared" in visible(),
                "draft survives closing another view",
            )
            window_key("p")
            until(
                lambda: events("tui_tab_selected")[-1]["tab"] != tab["tab"],
                "previous tab",
            )
            window_key("n")
            until(
                lambda: events("tui_tab_selected")[-1]["tab"] == tab["tab"],
                "return to new tab",
            )
            window_key("m")
            until(
                lambda: any(e["modal"] for e in events("tui_float_opened")),
                "modal inbox",
            )
            output.clear()
            send("\x1b1")
            until(
                lambda: any(
                    e.get("modal_active") for e in events("tui_action_rejected")
                ),
                "modal rejects background tab switch",
            )
            assert events("tui_tab_selected")[-1]["tab"] == tab["tab"]
            send("\x1b")
            until(
                lambda: any(
                    e["window"] == events("tui_float_opened")[-1]["window"]
                    for e in events("tui_window_closed")
                ),
                "modal close",
            )
            for rows, cols in [(12, 48), (35, 120)]:
                fcntl.ioctl(
                    slave,
                    termios.TIOCSWINSZ,
                    struct.pack("HHHH", rows, cols, 0, 0),
                )
                screen.resize(lines=rows, columns=cols)
                os.kill(process.pid, signal.SIGWINCH)
                for _ in range(5):
                    ready, _, _ = select.select([master], [], [], 0.03)
                    if ready:
                        chunk = os.read(master, 65536)
                        output.extend(chunk)
                        stream.feed(chunk)
            send("\x04")
            process.wait(timeout=8)
            assert process.returncode == 0
            assert termios.tcgetattr(slave) == original
            snapshots = [
                json.loads(line) for line in journal.read_text().splitlines()
            ]
            assert not snapshots[-1][
                "tasks"
            ], "window operations accidentally submitted a task"
            assert len(snapshots[-1]["agents"]) == 1
            assert not snapshots[-1]["runs"]
            assert (
                "shared draft" not in (logs / "diagnostic.jsonl").read_text()
            ), "editor content leaked into diagnostics"
            print(
                "PTY PASS: 11 removed slashes rejected, zero exact VT candidates; "
                "Ctrl+w s/c/v, shared buffer, float, Tab, mouse, modal, resize; "
                "zero Task/Run, one Agent, terminal restored"
            )
        finally:
            if process.poll() is None:
                process.kill()
                process.wait()
            os.close(master)
            os.close(slave)


if __name__ == "__main__":
    main()
