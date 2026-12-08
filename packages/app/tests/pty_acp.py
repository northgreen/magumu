#!/usr/bin/env python3
"""真实Linux PTY：外部stdio Agent任务、工具卡片、Journal及终端恢复"""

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


def run(cancel=False):
    with tempfile.TemporaryDirectory(prefix="magumu-acp-pty-") as directory:
        root = Path(directory)
        config = root / "config.json"
        config.write_text(
            json.dumps(
                {
                    "roles": [
                        {
                            "name": "implementer",
                            "system_prompt": "isolated",
                            "tools": [],
                            "capabilities": ["user.acp-test"] if cancel else [],
                            "execute": cancel,
                        }
                    ],
                    "providers": [],
                    "capabilities": [{
                        "name": "user.acp-test",
                        "description": "显式ACP权限桥验收",
                        "members": [{"kind": "tool", "name": "acp.bridge"}],
                    }] if cancel else [],
                    "external_agents": {
                        "fake": {
                            "program": "/usr/bin/python3",
                            "args": [
                                str(ROOT / "packages/acp/tests/fake_agent.py"),
                                directory,
                            ],
                        }
                    },
                }
            )
        )
        journal = root / "journal.jsonl"
        master, slave = pty.openpty()
        original = termios.tcgetattr(slave)
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 32, 120, 0, 0))
        process = subprocess.Popen(
            [
                str(BINARY),
                "--config",
                str(config),
                "--external-agent",
                "fake",
                "--workspace",
                directory,
                "--journal",
                str(journal),
                "--no-log",
            ],
            stdin=slave,
            stdout=slave,
            stderr=slave,
            start_new_session=True,
            env={
                **os.environ,
                "TERM": "xterm-256color",
                "HOME": str(root / "home"),
                "XDG_CONFIG_HOME": str(root / "global"),
                "XDG_STATE_HOME": str(root / "state"),
                "XDG_CACHE_HOME": str(root / "cache"),
                "ACP_SENTINEL_SECRET": "never-forward-this",
            },
        )
        screen = pyte.Screen(120, 32)
        stream = pyte.ByteStream(screen)
        output = bytearray()

        def pump():
            if select.select([master], [], [], 0.05)[0]:
                try:
                    chunk = os.read(master, 65536)
                    output.extend(chunk)
                    stream.feed(chunk)
                except OSError as error:
                    if error.errno != errno.EIO:
                        raise

        def snapshot():
            if journal.exists():
                for line in reversed(journal.read_bytes().splitlines()):
                    try:
                        return json.loads(line)
                    except json.JSONDecodeError:
                        continue
            return {}

        def until(predicate, label):
            deadline = time.monotonic() + 15
            while time.monotonic() < deadline:
                pump()
                if predicate():
                    return
                assert process.poll() is None, (label, output[-3000:])
            raise AssertionError((label, output[-3000:], snapshot()))

        try:
            until(lambda: b"MAGUMU" in output, "first frame")
            os.write(master, b"ACP terminal task\r")
            if cancel:
                until(
                    lambda: any(task["state"] == "AwaitingInput"
                                for task in snapshot().get("turns", {}).values()),
                    "real permission pending",
                )
                os.write(master, b"\x1b")
                deadline = time.monotonic() + 0.18
                while time.monotonic() < deadline:
                    pump()
                os.write(master, b"\x1b")
            expected = "Cancelled" if cancel else "Completed"
            until(
                lambda: any(
                    task["state"] == expected
                    for task in snapshot().get("turns", {}).values()
                ),
                "real task",
            )
            if not cancel:
                until(
                    lambda: "remote-finished" in "\n".join(screen.display),
                    "remote reply visible",
                )
            state = snapshot()
            assert len(state["runs"]) == 1
            run = next(iter(state["runs"].values()))
            assert run["requests"] == []
            if cancel:
                outcome = json.loads((root / "permission-outcome").read_text())
                assert outcome["outcome"] == "cancelled"
                assert all(item["expired"]
                           for item in state["interactions"].values())
            assert any(
                tool["state"].startswith("remote_reported:") for tool in state["tools"]
            )
            pid = int((root / "remote-pid").read_text())
            try:
                os.kill(pid, 0)
                raise AssertionError("external process still alive")
            except ProcessLookupError:
                pass
            os.write(master, b"\x04")
            until(lambda: process.poll() is not None, "clean exit")
            while select.select([master], [], [], 0.05)[0]:
                before = len(output)
                pump()
                if len(output) == before:
                    break
            assert process.returncode == 0, output[-3000:]
            assert termios.tcgetattr(slave) == original
            assert b"\x1b[?1049l" in output
            assert any(
                ("remote-prefix" if cancel else "remote-finished")
                in message["content"]
                for session in snapshot()["sessions"].values()
                for message in session["messages"]
            )
            print(
                "ACP PTY PASS: real Run, remote report, reply visible, "
                "minimum env, process reaped, Journal, terminal restored"
                + (", pending permission and double-Esc cancelled" if cancel else "")
            )
        finally:
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait(timeout=5)
            os.close(master)
            os.close(slave)


if __name__ == "__main__":
    run()
    run(cancel=True)
