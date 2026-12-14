#!/usr/bin/env python3
"""用临时持久会话和本地模型验证真实 TUI 历史分页。"""

import argparse
import errno
import fcntl
import json
import os
from pathlib import Path
import pty
import select
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import time

import pyte

APP_TESTS = Path(__file__).resolve().parents[2] / "app" / "tests"
sys.path.insert(0, str(APP_TESTS))
from pty_smoke import read_snapshot, scripted_model  # noqa: E402


def child_setup():
    os.setsid()
    fcntl.ioctl(0, termios.TIOCSCTTY, 0)


def run(binary):
    with tempfile.TemporaryDirectory(prefix="magumu-history-pty-") as name:
        directory = Path(name)
        with scripted_model(name) as configuration:
            settings = json.loads(configuration.read_text())
            settings["providers"][0]["models"][0]["context_length"] = 262144
            configuration.write_text(json.dumps(settings))
            exercise(binary, directory, configuration)


def exercise(binary, directory, configuration):
    journal = directory / "journal.jsonl"
    master, slave = pty.openpty()
    original = termios.tcgetattr(slave)
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 28, 100, 0, 0))
    environment = dict(os.environ)
    environment.update(
        {
            "TERM": "xterm-256color",
            "HOME": str(directory / "home"),
            "XDG_CONFIG_HOME": str(directory / "config"),
            "XDG_STATE_HOME": str(directory / "state"),
            "XDG_CACHE_HOME": str(directory / "cache"),
        }
    )
    process = subprocess.Popen(
        [
            str(binary),
            "--config",
            str(configuration),
            "--workspace",
            str(directory),
            "--trust-project",
            "--journal",
            str(journal),
            "--log-dir",
            str(directory / "logs"),
        ],
        stdin=slave,
        stdout=slave,
        stderr=slave,
        preexec_fn=child_setup,
        env=environment,
    )
    screen = pyte.Screen(100, 28)
    stream = pyte.ByteStream(screen)
    recent = bytearray()

    def pump(timeout=0.02):
        if not select.select([master], [], [], timeout)[0]:
            return False
        try:
            chunk = os.read(master, 65536)
        except OSError as error:
            if error.errno == errno.EIO:
                return False
            raise
        if not chunk:
            return False
        stream.feed(chunk)
        recent.extend(chunk)
        del recent[:-131072]
        return True

    def visible():
        # 宽字符续格允许为空，从实际 VT 单元格复原文字。
        return "\n".join(
            "".join(screen.buffer[y][x].data for x in range(screen.columns))
            for y in range(screen.lines)
        )

    def until(predicate, label, timeout=20):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            pump()
            if predicate():
                return
            if process.poll() is not None:
                raise AssertionError(f"{label}: exited {process.returncode}")
        raise AssertionError(f"{label}: timeout\n{visible()}\npages={pages()[-4:]}")

    def send(text):
        data = memoryview(text.encode())
        while data:
            if select.select([], [master], [], 0.02)[1]:
                written = os.write(master, data[:4096])
                data = data[written:]
            pump(0)

    def snapshot():
        return read_snapshot(journal) if journal.with_suffix(".sqlite").exists() else {}

    def messages():
        sessions = snapshot().get("sessions", {})
        return next(iter(sessions.values()), {}).get("messages", [])

    def settled():
        agents = snapshot().get("agents", {})
        return bool(agents) and all(
            agent.get("current") is None for agent in agents.values()
        )

    def events(name):
        path = directory / "logs" / "diagnostic.jsonl"
        if not path.exists():
            return []
        records = []
        for line in path.read_text().splitlines():
            try:
                fields = json.loads(line).get("fields", {})
            except json.JSONDecodeError:
                continue
            if fields.get("event") == name:
                records.append(fields)
        return records

    def pages():
        return events("tui_history_page_ready")

    try:
        until(lambda: "MAGUMU" in visible(), "initial frame")
        send("/model local/demo\r")
        until(
            lambda: any(
                value.get("requested") == "local/demo"
                for value in snapshot().get("model_selections", {}).values()
            ),
            "local fixture model",
        )
        content = "HISTORY_PAGE_HEAD\n" + ("中🙂 é fragment " * 20 + "\n") * 180
        assert len(content.encode()) > 64 * 1024
        send("\x1b[200~" + content + "\x1b[201~")
        send("\r")
        until(
            lambda: len(messages()) >= 2 and settled(),
            "large Unicode source committed",
        )
        send("HISTORY_PAGE_TAIL\r")
        until(
            lambda: (
                any(
                    "HISTORY_PAGE_TAIL" in message.get("content", "")
                    for message in messages()
                )
                and settled()
            ),
            "following source committed",
        )
        tail = len(messages()) - 1
        assert messages()[tail]["role"] == "assistant"
        assert "Fixture completed." in messages()[tail]["content"]
        until(
            lambda: bool(pages()) and pages()[-1].get("ordinal") == tail,
            "final assistant page committed without another request",
        )

        def tail_visible():
            frame = visible()
            earlier = frame.find("• journal.sqlite")
            latest = frame.rfind("Fixture completed.")
            return 0 <= earlier < latest

        until(tail_visible, "tail shows the preceding tool result and latest reply")
        send("\x1b[<0;60;10M\x1b[<0;60;10m")
        count = len(pages())
        send("\x1b[H")
        until(
            lambda: len(pages()) > count and pages()[-1].get("ordinal") == 0,
            "Home indexed seek",
        )
        until(lambda: "HISTORY_PAGE_HEAD" in visible(), "source head visible")

        def continued():
            return any(
                page["ordinal"] == 0 and page["body_offset"] > 0 for page in pages()
            )

        for _ in range(320):
            send("\x1b[<65;60;10M")
            pump(0.04)
            if continued():
                break
        until(continued, "mouse wheel reaches the next body page")
        count = len(pages())
        for _ in range(320):
            send("\x1b[<64;60;10M")
            pump(0.04)
            if any(
                page["ordinal"] == 0 and page["body_offset"] == 0
                for page in pages()[count:]
            ):
                break
        until(lambda: "HISTORY_PAGE_HEAD" in visible(), "wheel returns to head")
        assert all(0 <= page["page_bytes"] <= 64 * 1024 for page in pages())
        count = len(pages())
        send("\x1b[F")
        until(
            lambda: len(pages()) > count and pages()[-1].get("ordinal") == tail,
            "End indexed seek",
        )
        until(tail_visible, "source tail and preceding prompt visible")
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 35, 120, 0, 0))
        screen.resize(lines=35, columns=120)
        os.kill(process.pid, signal.SIGWINCH)
        until(lambda: "Fixture completed." in visible(), "tail retained on resize")
        closed = len(events("tui_window_closed"))
        send("\x17c")
        until(lambda: len(events("tui_window_closed")) == closed + 1, "window closed")
        send("\x04")
        deadline = time.monotonic() + 20
        # 退出帧和备用屏幕恢复序列可能分别留在 PTY 队列里。
        while process.poll() is None and time.monotonic() < deadline:
            pump()
        while pump(0):
            pass
        assert process.returncode == 0, recent[-2000:]
        assert termios.tcgetattr(slave) == original
        assert b"\x1b[?1049l" in recent
        print(
            "PTY PASS: persistent pages, Unicode continuation, Home/End, "
            "resize, window retirement and terminal restoration"
        )
    finally:
        if process.poll() is None:
            os.killpg(process.pid, signal.SIGKILL)
            process.wait(timeout=5)
        os.close(master)
        os.close(slave)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", required=True, type=Path)
    arguments = parser.parse_args()
    binary = arguments.binary.resolve(strict=True)
    run(binary)
