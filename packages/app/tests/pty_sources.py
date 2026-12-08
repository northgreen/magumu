#!/usr/bin/env python3
"""隔离 HOME 的真实终端：来源查询、重载与失败后保留旧代次，不发模型请求"""

import fcntl
import os
from pathlib import Path
import pty
import select
import signal
import struct
import subprocess
import tempfile
import termios
import time

import pyte

ROOT = Path(__file__).resolve().parents[3]
COMMON = Path(subprocess.check_output([
    "git", "-C", str(ROOT), "rev-parse",
    "--path-format=absolute", "--git-common-dir",
], text=True).strip())
BINARY = Path(os.environ.get(
    "MAGUMU_BIN", COMMON.parent / "target/debug/magumu"
))


def main():
    """使用合成HOME/项目验证来源查询与重载保旧，最终回收宿主和PTY。"""
    with tempfile.TemporaryDirectory(prefix="magumu-source-pty-") as temporary:
        root = Path(temporary)
        project = root / "project"
        (project / ".git").mkdir(parents=True)
        global_root = root / "config/magumu"
        global_root.mkdir(parents=True)
        rule = global_root / "AGENTS.md"
        rule.write_text("GLOBAL_PRIVATE_BODY", encoding="utf-8")
        (project / "AGENTS.md").write_text(
            "PROJECT_PRIVATE_BODY", encoding="utf-8"
        )
        master, slave = pty.openpty()
        original = termios.tcgetattr(slave)
        fcntl.ioctl(
            slave, termios.TIOCSWINSZ, struct.pack("HHHH", 45, 160, 0, 0)
        )
        screen = pyte.Screen(160, 45)
        stream = pyte.ByteStream(screen)

        def child():
            os.setsid()
            fcntl.ioctl(0, termios.TIOCSCTTY, 0)

        environment = {
            "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
            "HOME": str(root / "home"),
            "XDG_CONFIG_HOME": str(root / "config"),
            "XDG_STATE_HOME": str(root / "state"),
            "XDG_CACHE_HOME": str(root / "cache"),
            "TERM": "xterm-256color",
        }
        process = subprocess.Popen(
            [
                str(BINARY),
                "--memory",
                "--log-dir",
                str(root / "log"),
                "--log-level",
                "debug",
                "--trust-project",
                "--workspace",
                str(project),
            ],
            stdin=slave,
            stdout=slave,
            stderr=slave,
            env=environment,
            preexec_fn=child,
        )

        def visible():
            return "\n".join(
                "".join(screen.buffer[y][x].data for x in range(screen.columns))
                for y in range(screen.lines)
            )

        def pump():
            if select.select([master], [], [], 0.04)[0]:
                try:
                    stream.feed(os.read(master, 65536))
                except OSError:
                    pass

        def until(marker):
            deadline = time.monotonic() + 12
            while time.monotonic() < deadline:
                pump()
                if marker in visible():
                    return
                if process.poll() is not None:
                    raise AssertionError(
                        (marker, process.returncode, visible())
                    )
            log = root / "log/diagnostic.jsonl"
            tail = log.read_text().splitlines()[-15:] if log.exists() else []
            raise AssertionError((marker, visible(), tail))

        def command(text, marker):
            # Esc 取消局部候选状态；完整命令的首个 Enter 可能先接受候选。
            log = root / "log/diagnostic.jsonl"
            before = log.read_text().count('"event":"source_command_started"')
            os.write(master, b"\x1b")
            deadline = time.monotonic() + 0.2
            while time.monotonic() < deadline:
                pump()
            os.write(master, text.encode())
            deadline = time.monotonic() + 0.2
            while time.monotonic() < deadline:
                pump()
            os.write(master, b"\r")
            deadline = time.monotonic() + 0.2
            while time.monotonic() < deadline:
                pump()
            if (
                log.read_text().count('"event":"source_command_started"')
                == before
            ):
                os.write(master, b"\r")
            deadline = time.monotonic() + 12
            while (
                log.read_text().count('"event":"source_command_started"')
                <= before
            ):
                assert time.monotonic() < deadline, (text, visible())
                pump()
            until(marker)
            assert (
                log.read_text().count('"event":"source_command_started"')
                > before
            )

        try:
            until("Builder")
            command("/inspect instructions", "generation=1")
            assert "GLOBAL_PRIVATE_BODY" not in visible()
            assert "PROJECT_PRIVATE_BODY" not in visible()
            rule.write_text("GLOBAL_CHANGED_PRIVATE_BODY", encoding="utf-8")
            command("/inspect instructions reload", "generation=2")
            rule.write_bytes(b"\xff")
            command("/inspect instructions reload", "InvalidEncoding")
            command("/inspect instructions", "generation=2")
            command("/config-sources", "<builtin>")
            assert not (root / "state").exists()
            log = (root / "log/diagnostic.jsonl").read_text()
            assert '"event":"model_request_prepared"' not in log
            assert '"command":"CreateTask"' not in log
            os.write(master, b"\x04")
            deadline = time.monotonic() + 10
            while process.poll() is None and time.monotonic() < deadline:
                pump()
            assert process.poll() == 0, visible()
            assert termios.tcgetattr(slave) == original
            print("来源 PTY 通过：查询/重载/失败保旧/脱敏/终端恢复")
        finally:
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()
            os.close(master)
            os.close(slave)


if __name__ == "__main__":
    main()
