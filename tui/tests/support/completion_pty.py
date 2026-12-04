#!/usr/bin/env python3
"""通过真实 PTY 的可见草稿验证慢候选期间的事件循环响应。"""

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


def scenario(binary):
    with tempfile.TemporaryDirectory(prefix="magumu-completion-") as directory:
        root = Path(directory)
        master, slave = pty.openpty()
        original = termios.tcgetattr(slave)
        size = struct.pack("HHHH", 35, 120, 0, 0)
        fcntl.ioctl(slave, termios.TIOCSWINSZ, size)

        def setup():
            os.setsid()
            fcntl.ioctl(0, termios.TIOCSCTTY, 0)

        env = {
            **os.environ,
            "MAGUMU_COMPLETION_ROOT": directory,
            "HOME": directory,
            "XDG_CONFIG_HOME": str(root / "config"),
            "XDG_STATE_HOME": str(root / "state"),
            "XDG_CACHE_HOME": str(root / "cache"),
            "TERM": "xterm-256color",
        }
        process = subprocess.Popen(
            [binary, "--exact", "completion_child", "--nocapture"],
            stdin=slave,
            stdout=slave,
            stderr=slave,
            preexec_fn=setup,
            env=env,
        )
        screen = pyte.Screen(120, 35)
        stream = pyte.ByteStream(screen)
        output = bytearray()

        def pump():
            if select.select([master], [], [], 0.005)[0]:
                data = os.read(master, 65536)
                output.extend(data)
                stream.feed(data)

        def until(check, label, seconds=12):
            deadline = time.monotonic() + seconds
            while time.monotonic() < deadline:
                pump()
                if check():
                    return
                assert process.poll() is None, (label, output[-5000:])
            evidence = {
                p.name: p.read_text() for p in root.iterdir() if p.is_file()
            }
            raise AssertionError((label, evidence, output[-5000:]))

        try:
            until(lambda: "MAGUMU" in "\n".join(screen.display), "首屏")
            os.write(master, b"/")
            until(lambda: (root / "call-1").exists(), "候选实际调用")
            started = time.monotonic()
            os.write(master, b"hel")
            until(
                lambda: "/hel" in "\n".join(screen.display),
                "慢候选期间收键及绘制",
                seconds=0.20,
            )
            input_ms = round((time.monotonic() - started) * 1000)
            # 等最新草稿进入实际调用，确认退出发生于提供者等待期间。
            until(
                lambda: any(
                    p.read_text() == "/hel" for p in root.glob("call-*")
                ),
                "最新请求接续",
            )
            call = next(
                p for p in root.glob("call-*") if p.read_text() == "/hel"
            )
            returned = root / call.name.replace("call-", "returned-", 1)
            assert not returned.exists(), "退出前须有真实在途调用"
            calls_before_quit = {p.name for p in root.glob("call-*")}
            started = time.monotonic()
            quit_offset = len(output)
            os.write(master, b"\x04")

            def restored():
                return (
                    b"\x1b[?1049l" in output[quit_offset:]
                    and termios.tcgetattr(slave) == original
                )

            # UI 响应按真实终端恢复计量，独立于 core 惯性调用排空。
            until(restored, "退出响应及终端恢复", seconds=0.20)
            restore_ms = round((time.monotonic() - started) * 1000)
            assert not returned.exists(), "终端应在慢调用返回前恢复"
            # Scope 关闭继续等待已接受调用；给资源回收单独的有界期限。
            until(lambda: (root / "exited").exists(), "候选 Scope 排空", seconds=1)
            drain_ms = round((time.monotonic() - started) * 1000)
            assert returned.exists(), "关闭必须等待真实提供者返回"
            assert {p.name for p in root.glob("call-*")} == calls_before_quit, (
                "退出后的状态通知应只排空现有调用"
            )
            provider_ms = int(returned.read_text()) / 1000
            assert provider_ms >= 250, provider_ms
            until(lambda: process.poll() is not None, "进程退出", seconds=2)
            assert process.returncode == 0, output[-5000:]
            assert termios.tcgetattr(slave) == original
            assert b"COMPLETION_CLEAN endpoints=0 active=0" in output
            print({
                "input_frame_ms": input_ms,
                "quit_terminal_restore_ms": restore_ms,
                "quit_scope_drained_ms": drain_ms,
                "provider_call_ms": round(provider_ms),
                "active": 0,
                "endpoints": 0,
            })
        finally:
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()
            os.close(master)
            os.close(slave)


if __name__ == "__main__":
    scenario(sys.argv[1])
