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
        if select.select([master], [], [], timeout)[0]:
            try:
                chunk = os.read(master, 65536)
            except OSError as error:
                if error.errno == errno.EIO:
                    return
                raise
            stream.feed(chunk)
            recent.extend(chunk)
            del recent[:-131072]

    def visible():
        return "\n".join(screen.display)

    def until(predicate, label, timeout=20):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            pump()
            if predicate():
                return
            if process.poll() is not None:
                raise AssertionError(f"{label}: exited {process.returncode}")
        raise AssertionError(f"{label}: timeout\n{visible()}")

    def send(text):
        data = memoryview(text.encode())
        while data:
            if select.select([], [master], [], 0.02)[1]:
                written = os.write(master, data[:4096])
                data = data[written:]
            pump(0)

    def snapshot():
        return (
            read_snapshot(journal)
            if journal.with_suffix(".sqlite").exists()
            else {}
        )

    def messages():
        sessions = snapshot().get("sessions", {})
        return next(iter(sessions.values()), {}).get("messages", [])

    def settled():
        agents = snapshot().get("agents", {})
        return bool(agents) and all(
            agent.get("current") is None for agent in agents.values()
        )

    def pages():
        path = directory / "logs" / "diagnostic.jsonl"
        if not path.exists():
            return []
        records = []
        for line in path.read_text().splitlines():
            try:
                fields = json.loads(line).get("fields", {})
            except json.JSONDecodeError:
                continue
            if fields.get("event") == "tui_history_page_ready":
                records.append(fields)
        return records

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
        content = "HISTORY_PAGE_HEAD\n" + "中🙂 é fragment " * 1800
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
        until(lambda: bool(pages()), "managed source page committed")
        send("\x1b1")
        send("\x1b[<0;60;10M\x1b[<0;60;10m")
        count = len(pages())
        send("\x1b[H")
        until(
            lambda: len(pages()) > count and pages()[-1].get("ordinal") == 0,
            "Home indexed seek",
        )
        until(lambda: "HISTORY_PAGE_HEAD" in visible(), "source head visible")
        for _ in range(40):
            send("\x1b[6~")
            pump(0.03)
            if any(page.get("body_offset", 0) > 0 for page in pages()):
                break
        until(
            lambda: any(page.get("body_offset", 0) > 0 for page in pages()),
            "Content continuation visible",
        )
        assert all(0 <= page["page_bytes"] <= 16384 for page in pages())
        count = len(pages())
        send("\x1b[F")
        until(
            lambda: (
                len(pages()) > count
                and pages()[-1].get("ordinal") == len(messages()) - 1
            ),
            "End indexed seek",
        )
        fcntl.ioctl(
            slave, termios.TIOCSWINSZ, struct.pack("HHHH", 35, 120, 0, 0)
        )
        screen.resize(lines=35, columns=120)
        os.kill(process.pid, signal.SIGWINCH)
        pump(0.1)
        assert process.poll() is None
        send("\x17c")
        pump(0.1)
        assert process.poll() is None, "window close terminated application"
        send("\x04")
        process.wait(timeout=20)
        pump(0)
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
