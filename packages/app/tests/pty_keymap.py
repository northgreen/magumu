#!/usr/bin/env python3
"""真实终端：模式、Hydra连续操作、Esc退出、原子粘贴及按键解释不执行"""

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


def main():
    """隔离配置运行PTY；验证按键路由未创建任务并回收进程与fd。"""
    with tempfile.TemporaryDirectory(prefix="magumu-keymap-") as temporary:
        directory = Path(temporary)
        config = {
            "modes": {
                "edit": {"bindings": [{"keys": ["F2"], "mode": "browse"}]},
                "browse": {"bindings": [{"keys": ["F3"], "mode": "writing"}]},
                "writing": {"extends": ["edit"]},
            },
        }
        discovery = os.environ.get("MAGUMU_KEYMAP_DISCOVERY") == "1"
        user_config = directory / "config" / "magumu"
        user_config.mkdir(parents=True)
        keys = user_config / "keys.jsonc" if discovery else directory / "keys.json"
        document = json.dumps(config)
        keys.write_text("/*键位发现*/\r\n" + document[:-1] + ",}")
        key_arguments = [] if discovery else ["--keys", str(keys)]
        environment = {
            **os.environ,
            "TERM": "xterm-256color",
            "HOME": temporary,
            "XDG_CONFIG_HOME": str(directory / "config"),
            "XDG_STATE_HOME": str(directory / "state"),
            "XDG_CACHE_HOME": str(directory / "cache"),
        }
        environment.pop("MAGUMU_CONFIG", None)
        master, slave = pty.openpty()
        original = termios.tcgetattr(slave)
        fcntl.ioctl(
            slave, termios.TIOCSWINSZ, struct.pack("HHHH", 35, 120, 0, 0)
        )
        screen = pyte.Screen(120, 35)
        stream = pyte.ByteStream(screen)
        output = bytearray()

        def child():
            os.setsid()
            fcntl.ioctl(0, termios.TIOCSCTTY, 0)

        process = subprocess.Popen(
            [
                os.environ.get(
                    "MAGUMU_BIN", str(COMMON.parent / "target/debug/magumu")
                ),
                "--memory",
                "--workspace",
                temporary,
                *key_arguments,
                "--log-dir",
                str(directory / "logs"),
                "--log-level",
                "debug",
            ],
            stdin=slave,
            stdout=slave,
            stderr=slave,
            preexec_fn=child,
            env=environment,
        )

        def pump():
            if select.select([master], [], [], 0.03)[0]:
                try:
                    data = os.read(master, 65536)
                    output.extend(data)
                    stream.feed(data)
                except OSError:
                    pass

        def visible():
            return "\n".join(
                "".join(screen.buffer[y][x].data for x in range(screen.columns))
                for y in range(screen.lines)
            )

        def until(check, label):
            deadline = time.monotonic() + 10
            while time.monotonic() < deadline:
                pump()
                if check():
                    return
                assert process.poll() is None, (
                    label,
                    process.returncode,
                    visible(),
                )
            raise AssertionError((label, visible()))

        def send(text):
            os.write(master, text.encode())

        def events(name):
            path = directory / "logs/diagnostic.jsonl"
            if not path.exists():
                return []
            result = []
            for line in path.read_bytes().splitlines():
                try:
                    fields = json.loads(line)["fields"]
                except (json.JSONDecodeError, KeyError):
                    continue
                if fields.get("event") == name:
                    result.append(fields)
            return result

        try:
            until(lambda: "MAGUMU" in visible(), "startup")
            send("draft")
            until(lambda: "draft" in visible(), "editable default")
            send("\x1bOQ")  # F2 -> browse
            until(lambda: "[browse]" in visible(), "browse mode visible")
            send("z")
            for _ in range(5):
                pump()
            assert "draftz" not in visible()
            send("\x1bOR")  # F3 -> edit
            until(
                lambda: "[writing]" in visible(),
                "custom mode inherits edit input",
            )
            send("z")
            until(lambda: "draftz" in visible(), "text resumes")
            send("\x17 ")
            until(lambda: "Esc 退出" in visible(), "hydra hint")
            count = len(events("tui_window_split"))
            send("vv")
            until(
                lambda: len(events("tui_window_split")) == count + 2,
                "hydra repeats without prefix",
            )
            send("\x1b")
            until(lambda: "Esc 退出" not in visible(), "escape exits hydra")
            send("x")
            until(
                lambda: "draftzx" in visible(),
                "escape preserves text and resumes typing",
            )
            count = len(events("tui_window_split"))
            send("\x1b[200~vv\x1b[201~")
            until(lambda: "draftzxvv" in visible(), "atomic paste")
            assert len(events("tui_window_split")) == count
            send("\x03")
            send("/describe-key Ctrl+d\r")
            until(lambda: "未执行动作" in visible(), "describe key never quits")
            assert process.poll() is None
            send("\x1b")
            until(
                lambda: "KEYMAP W" not in visible(),
                "close key explanation before quit",
            )
            send("\x04")
            deadline = time.monotonic() + 10
            while process.poll() is None and time.monotonic() < deadline:
                pump()
            assert process.poll() == 0, (process.poll(), visible())
            assert termios.tcgetattr(slave) == original
            assert b"\x1b[?1049l" in output
            print(
                "PTY PASS: strict keymap -> view-local mode"
                " -> continuous hydra split -> Esc resumes editing"
                " -> atomic paste -> describe-key does not execute"
                " -> clean shutdown"
            )
        finally:
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()
            os.close(master)
            os.close(slave)


if __name__ == "__main__":
    main()
