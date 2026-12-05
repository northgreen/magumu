#!/usr/bin/env python3
"""仅驱动 startup_lifecycle 的测试子进程；验证真实终端与初始化握手。"""

import fcntl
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


def scenario(binary, case):
    with tempfile.TemporaryDirectory(prefix="magumu-startup-lifecycle-") as directory:
        root = Path(directory)
        master, slave = pty.openpty()
        original = termios.tcgetattr(slave)
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 35, 120, 0, 0))

        def setup():
            os.setsid()
            fcntl.ioctl(0, termios.TIOCSCTTY, 0)

        environment = {
            **os.environ,
            "MAGUMU_STARTUP_CASE": case,
            "MAGUMU_STARTUP_ROOT": directory,
            "TERM": "xterm-256color",
            "HOME": directory,
            "XDG_CONFIG_HOME": str(root / "config"),
            "XDG_STATE_HOME": str(root / "state"),
            "XDG_CACHE_HOME": str(root / "cache"),
        }
        process = subprocess.Popen(
            [binary, "--exact", "startup_child", "--nocapture"],
            stdin=slave,
            stdout=slave,
            stderr=slave,
            preexec_fn=setup,
            env=environment,
        )
        screen = pyte.Screen(120, 35)
        stream = pyte.ByteStream(screen)
        output = bytearray()
        started = time.monotonic()

        def visible():
            return "\n".join(screen.display)

        def pump(duration=0.02):
            if select.select([master], [], [], duration)[0]:
                data = os.read(master, 65536)
                output.extend(data)
                stream.feed(data)

        def until(check, label):
            deadline = time.monotonic() + 12
            while time.monotonic() < deadline:
                pump()
                if check():
                    return
                assert process.poll() is None, (case, label, output[-5000:])
            raise AssertionError((case, label, visible(), output[-5000:]))

        try:
            if case == "initialize-failure":
                until(lambda: process.poll() is not None, "synchronous failure")
                assert not (root / "setup-started").exists()
                assert b"\x1b[?1049h" not in output
            else:
                until(lambda: (root / "setup-started").exists(), "setup started")
                # 握手确认 setup 正在等待；完成前不能创建终端或收业务输入。
                pump(0.15)
                assert b"\x1b[?1049h" not in output
                assert "MAGUMU" not in visible()
                if case == "cancel":
                    (root / "cancel").touch()
                    until(lambda: process.poll() is not None, "cancel setup")
                elif case == "failure":
                    (root / "release").touch()
                    until(lambda: process.poll() is not None, "setup failure")
                    assert b"\x1b[?1049h" not in output
                else:
                    (root / "release").touch()
                    until(lambda: "MAGUMU" in visible(), "real frame")
                    if case == "snapshot-gap":
                        expected = (root / "expected-agent").read_text()
                        until(lambda: expected in visible(),
                              "setup change visible without a later event")
                    frame_ms = round((time.monotonic() - started) * 1000)
                    os.write(master, b"STARTUP_INPUT")
                    until(lambda: "STARTUP_INPUT" in visible(), "input rendered")
                    input_ms = round((time.monotonic() - started) * 1000)
                    os.write(master, b"\x04")
                    until(lambda: process.poll() is not None, "exit")
                    print({"case": case, "frame_ms": frame_ms, "input_ms": input_ms})
            assert process.returncode == 0, output[-5000:]
            assert termios.tcgetattr(slave) == original
            assert f"STARTUP_CLEAN endpoints=0 case={case}".encode() in output
        finally:
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()
            os.close(master)
            os.close(slave)


cases = ("cancel", "failure", "initialize-failure", "legacy", "snapshot-gap")
for case in cases:
    scenario(sys.argv[1], case)
print(
    "PTY PASS: complete setup before input, cancellation, failures, endpoints=0"
)
