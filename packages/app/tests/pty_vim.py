#!/usr/bin/env python3
"""真实VT：Vim模式、Unicode、共享撤销、平台剪贴板字节及安全退出。"""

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

ROOT = Path(__file__).resolve().parents[3]
COMMON = Path(subprocess.check_output([
    "git", "-C", str(ROOT), "rev-parse",
    "--path-format=absolute", "--git-common-dir",
], text=True).strip())


def main():
    with tempfile.TemporaryDirectory(prefix="magumu-vim-") as temporary:
        directory = Path(temporary)
        keys = directory / "keys.json"
        keys.write_text(json.dumps({"modes": {"edit": {"extends": ["vim"]}}}))
        config = directory / "config.json"
        config.write_text(
            json.dumps(
                {
                    "providers": [],
                    "roles": [
                        {"name": "reviewer", "system_prompt": "test", "tools": []}
                    ],
                }
            )
        )
        # 临时后端替身经过正式Clipboard组件，确认真实管道字节并隔离系统剪贴板。
        clip = directory / "clip"
        fail = directory / "fail"
        xclip = directory / "xclip"
        xclip.write_text(
            f"#!{sys.executable}\n"
            "import sys\nfrom pathlib import Path\n"
            f"p=Path({str(clip)!r})\n"
            f"if Path({str(fail)!r}).exists(): sys.exit(1)\n"
            "if '-out' in sys.argv: sys.stdout.buffer.write(p.read_bytes())\n"
            "else: p.write_bytes(sys.stdin.buffer.read())\n"
        )
        xclip.chmod(0o700)
        master, slave = pty.openpty()
        original = termios.tcgetattr(slave)
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 35, 120, 0, 0))
        screen = pyte.Screen(120, 35)
        stream = pyte.ByteStream(screen)
        output = bytearray()

        def child():
            os.setsid()
            fcntl.ioctl(0, termios.TIOCSCTTY, 0)

        env = {
            **os.environ,
            "TERM": "xterm-256color",
            "DISPLAY": ":test",
            "PATH": str(directory) + os.pathsep + os.environ["PATH"],
        }
        env.pop("WAYLAND_DISPLAY", None)
        process = subprocess.Popen(
            [
                os.environ.get(
                    "MAGUMU_BIN", str(COMMON.parent / "target/debug/magumu")
                ),
                "--config",
                str(config),
                "--keys",
                str(keys),
                "--workspace",
                temporary,
                "--memory",
                "--log-dir",
                str(directory / "logs"),
            ],
            stdin=slave,
            stdout=slave,
            stderr=slave,
            preexec_fn=child,
            env=env,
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
            return "\n".join(screen.display)

        def until(check, label):
            deadline = time.monotonic() + 10
            while time.monotonic() < deadline:
                pump()
                if check():
                    return
                assert process.poll() is None, (label, visible())
            raise AssertionError((label, visible()))

        def send(text):
            os.write(master, text.encode())

        def mode(name):
            until(lambda: f"[{name}" in visible(), name)

        try:
            mode("NORMAL")
            send("ione two\rthree")
            mode("INSERT")
            until(lambda: "three" in visible(), "insert newline")
            send("\x1b")
            mode("NORMAL")
            send("u")
            until(lambda: "one two" not in visible(), "insert session undo")
            send("\x12")
            until(lambda: "one two" in visible(), "redo")
            send("gg0dw")
            until(lambda: "one two" not in visible() and "two" in visible(), "dw")
            send("u")
            until(lambda: "one two" in visible(), "operator undo")
            send("gg0vl")
            mode("VISUAL")
            send("\x1by")  # Alt+y → 正式ClipboardClient.write_text
            until(
                lambda: clip.exists() and clip.read_bytes() == b"on", "clipboard bytes"
            )
            mode("NORMAL")
            send("v")
            mode("VISUAL")
            fail.touch()
            send("\x1by")
            until(lambda: "BackendFailed" in visible(), "typed clipboard failure")
            assert "[VISUAL" in visible(), visible()
            fail.unlink()
            send("\x1b")
            mode("NORMAL")
            clip.write_bytes("中文👩‍💻\n".encode())
            send("\x1bp")
            until(lambda: "中文" in visible(), "platform paste literal")
            send("u")
            until(lambda: "中文" not in visible(), "paste undo")
            send("\x1b[200~dd\n原文\x1b[201~")
            until(lambda: "原文" in visible(), "bracketed paste")
            send("u")
            until(lambda: "原文" not in visible(), "bracketed undo")
            send("\x03")
            send("\x1b[200~alpha\nbravo\ncharlie\ndelta\x1b[201~")
            until(lambda: "delta" in visible(), "count fixture")
            send("3ggd2G")
            until(lambda: "bravo" not in visible() and "charlie" not in visible()
                  and "alpha" in visible() and "delta" in visible(), "d2G absolute range")
            send("u")
            until(lambda: "bravo" in visible(), "count range undo")
            send("3ggd2gg")
            until(lambda: "bravo" not in visible() and "charlie" not in visible(),
                  "d2gg absolute range")
            send("\x03")
            send("i/hlp\t")
            until(lambda: "/help " in visible(), "canonical completion")
            send("\x1b")
            mode("NORMAL")
            send("0.")
            until(lambda: "/help /help " in visible(), "completion dot literal replay")
            send("u")
            until(lambda: "/help /help " not in visible(), "completion dot undo")
            send("i")
            mode("INSERT")
            send("\x17v")
            mode("NORMAL")
            send("\x1b[<0;3;30M\x1b[<0;3;30m")
            mode("INSERT")
            send("\x03")
            send("/describe-key Ctrl+d")
            send("\x1b")
            mode("NORMAL")
            send("\r")
            until(lambda: "未执行动作" in visible(), "Normal Enter submits command")
            send("\x1b")
            until(lambda: "未执行动作" not in visible(), "close help")
            send("\x04")
            until(lambda: process.poll() is not None, "safe quit")
            assert process.returncode == 0, visible()
            assert termios.tcgetattr(slave) == original
            assert b"\x1b[?1049l" in output
            print(
                "PTY PASS: modes/newline/operator/shared-window/undo/redo; "
                "ClipboardClient raw Unicode bytes + typed failure preserves Visual; "
                "literal bracketed paste; Ctrl+D restores terminal"
            )
        finally:
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()
            os.close(master)
            os.close(slave)


if __name__ == "__main__":
    main()
