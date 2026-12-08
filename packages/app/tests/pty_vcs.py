#!/usr/bin/env python3
"""2026 VCS 状态验收：真实临时 Git/JJ 与 VT 画面，状态根均在仓库外。"""

import errno
import fcntl
import os
from pathlib import Path
import pty
import re
import select
import signal
import struct
import subprocess
import tempfile
import termios
import time

import pyte
from model_fixture import scripted_model

ROOT = Path(__file__).resolve().parents[3]
COMMON = Path(subprocess.check_output([
    "git", "-C", str(ROOT), "rev-parse",
    "--path-format=absolute", "--git-common-dir",
], text=True).strip())
BINARY = Path(os.environ.get(
    "MAGUMU_BIN", COMMON.parent / "target/debug/magumu"
))


def checked(root, *args):
    result = subprocess.run(args, cwd=root, capture_output=True, text=True, check=False)
    assert result.returncode == 0, result.stderr
    return result.stdout.strip()


def git(root, *args):
    return checked(
        root,
        "git",
        "-c",
        "user.name=VCS Test",
        "-c",
        "user.email=test@example.invalid",
        "-c",
        "commit.gpgsign=false",
        *args,
    )


class Terminal:
    def __init__(self, base, workspace, config):
        self.master, self.slave = pty.openpty()
        self.original = termios.tcgetattr(self.slave)
        fcntl.ioctl(self.slave, termios.TIOCSWINSZ, struct.pack("HHHH", 28, 120, 0, 0))
        self.screen = pyte.Screen(120, 28)
        self.stream = pyte.ByteStream(self.screen)
        self.output = bytearray()

        def child_setup():
            os.setsid()
            fcntl.ioctl(0, termios.TIOCSCTTY, 0)

        self.process = subprocess.Popen(
            [
                str(BINARY),
                "--restrict-project",
                "--config",
                str(config),
                "--workspace",
                str(workspace),
                "--journal",
                str(base / "history.jsonl"),
                "--log-dir",
                str(base / "logs"),
            ],
            stdin=self.slave,
            stdout=self.slave,
            stderr=self.slave,
            preexec_fn=child_setup,
            env={
                **os.environ,
                "TERM": "xterm-256color",
                "HOME": str(base / "home"),
                "XDG_CONFIG_HOME": str(base / "config"),
                "XDG_STATE_HOME": str(base / "state"),
                "XDG_CACHE_HOME": str(base / "cache"),
            },
        )

    def pump(self):
        ready, _, _ = select.select([self.master], [], [], 0.05)
        if ready:
            try:
                data = os.read(self.master, 65536)
            except OSError as error:
                if error.errno == errno.EIO:
                    return
                raise
            self.output.extend(data)
            self.stream.feed(data)

    def bottom(self):
        return self.screen.display[-1].rstrip()

    def until(self, predicate, label):
        deadline = time.monotonic() + 12
        while time.monotonic() < deadline:
            self.pump()
            if predicate():
                return
            assert self.process.poll() is None, self.output[-4000:]
        raise AssertionError(f"{label}: {self.screen.display!r}")

    def expect(self, text):
        self.until(lambda: self.bottom().endswith(text), text)
        index = self.bottom().index(text)
        right = self.screen.buffer[27][index]
        left = self.screen.buffer[27][1]
        assert (right.fg, right.bg) == (left.fg, left.bg)
        assert self.bottom().endswith(text), self.bottom()

    def close(self):
        try:
            os.write(self.master, b"\x04")
            deadline = time.monotonic() + 8
            while self.process.poll() is None and time.monotonic() < deadline:
                self.pump()
            self.process.wait(timeout=1)
            self.pump()
            assert self.process.returncode == 0, self.output[-4000:]
            assert termios.tcgetattr(self.slave) == self.original
            assert b"\x1b[?1049l" in self.output
        finally:
            if self.process.poll() is None:
                os.killpg(self.process.pid, signal.SIGKILL)
                self.process.wait()
            os.close(self.master)
            os.close(self.slave)


def run_git(base, config):
    workspace = base / "Git workspace with spaces"
    workspace.mkdir()
    terminal = Terminal(base, workspace, config)
    try:
        terminal.expect("无仓库")
        git(workspace, "init")
        terminal.expect("Git 未提交")
        (workspace / "file").write_text("baseline")
        git(workspace, "add", ".")
        git(workspace, "commit", "-m", "baseline")
        commit = git(workspace, "rev-parse", "HEAD")[:8]
        terminal.expect(f"Git {commit}")
        (workspace / "file").write_text("dirty")
        terminal.expect(f"Git {commit} *")
        git(workspace, "restore", "file")
        terminal.expect(f"Git {commit}")
        head = workspace / ".git/HEAD"
        original = head.read_bytes()
        head.unlink()
        terminal.expect("VCS 查询失败")
        head.write_bytes(original)
        terminal.expect(f"Git {commit}")
        fcntl.ioctl(
            terminal.slave,
            termios.TIOCSWINSZ,
            struct.pack("HHHH", 28, 80, 0, 0),
        )
        terminal.screen.resize(lines=28, columns=80)
        os.kill(terminal.process.pid, signal.SIGWINCH)
        terminal.expect(f"Git {commit}")
    finally:
        terminal.close()


def run_jj(base, config):
    workspace = base / "JJ colocated space"
    workspace.mkdir()
    checked(workspace, "jj", "git", "init", "--colocate")
    terminal = Terminal(base, workspace, config)
    try:
        terminal.until(
            lambda: re.search(r"JJ [0-9a-f]{8} / [a-z]{8}$", terminal.bottom()),
            "JJ preferred",
        )
        label = "JJ " + terminal.bottom().rsplit("JJ ", 1)[1]
        terminal.expect(label)
        assert " / " in terminal.bottom(), terminal.bottom()
        assert "Git " not in terminal.bottom(), terminal.bottom()
        (workspace / "file").write_text("JJ dirty")
        terminal.until(lambda: terminal.bottom().endswith(" *"), "JJ dirty")
        checked(workspace, "jj", "restore", "file")
        terminal.until(
            lambda: "JJ " in terminal.bottom() and not terminal.bottom().endswith(" *"),
            "JJ clean",
        )
    finally:
        terminal.close()


if __name__ == "__main__":
    for scenario in [run_git, run_jj]:
        with tempfile.TemporaryDirectory(prefix="magumu-vcs-vt-") as directory:
            base = Path(directory)
            with scripted_model(directory) as configuration:
                scenario(base, configuration)
            print(f"PTY PASS: {scenario.__name__} live VCS + theme + restore")
