#!/usr/bin/env python3
"""真实VT验证即时滚轮、平滑翻页、反向和收键；仅访问本地模型。"""

import fcntl
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import math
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
import threading
import time

import pyte
from pty_window_wrap import Screen

ROOT = Path(__file__).resolve().parents[3]
COMMON = Path(subprocess.check_output([
    "git", "-C", str(ROOT), "rev-parse",
    "--path-format=absolute", "--git-common-dir",
], text=True).strip())
REPLY = (
    "```rust\n"
    + "".join(f"LINE_{i:03} 中文 👩‍💻 code\n" for i in range(300))
    + "```\nSCROLL_END"
)


def run_case(binary, reduced, parent):
    requests = []

    class Model(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_POST(self):
            requests.append(self.rfile.read(int(self.headers["Content-Length"])))
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            data = {"choices": [{"delta": {"content": REPLY}}]}
            self.wfile.write(("data: " + json.dumps(data) + "\n\n").encode())
            self.wfile.write(b"data: [DONE]\n\n")
            self.wfile.flush()

    server = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    server.daemon_threads = True
    threading.Thread(target=server.serve_forever, daemon=True).start()
    with tempfile.TemporaryDirectory(prefix="vt-", dir=parent) as directory:
        root = Path(directory)
        config = {
            "roles": [{"name": "reviewer", "system_prompt": "test", "tools": []}],
            "providers": [
                {
                    "name": "local",
                    "adapter": "openai-chat-completions",
                    "endpoint": f"http://127.0.0.1:{server.server_port}/v1/chat/completions",
                    "api_key_env": None,
                    "models": [
                        {
                            "name": "test",
                            "model": "test",
                            "context_length": 65536,
                            "max_output_tokens": 8192,
                            "output_limit": 4096,
                        }
                    ],
                }
            ],
        }
        path = root / "config.json"
        path.write_text(json.dumps(config))
        keys = root / "keys.json"
        keys.write_text(json.dumps({"scroll": {"reduced_motion": reduced}}))
        master, slave = pty.openpty()
        original = termios.tcgetattr(slave)
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 35, 120, 0, 0))

        def setup():
            os.setsid()
            fcntl.ioctl(0, termios.TIOCSCTTY, 0)

        process = subprocess.Popen(
            [
                binary,
                "--restrict-project",
                "--config",
                str(path),
                "--keys",
                str(keys),
                "--workspace",
                directory,
                "--memory",
                "--no-log",
            ],
            stdin=slave,
            stdout=slave,
            stderr=slave,
            preexec_fn=setup,
            env={**os.environ, "TERM": "xterm-256color"},
        )
        screen = Screen(120, 35)
        stream = pyte.ByteStream(screen)
        trajectory = []
        output_bytes = 0

        def rows():
            # pyte.display按单码点宽度拼行，ZWJ占位格可能为空。
            # 直接读取VT单元格，ASCII源行锚点仍保持完整身份。
            return ["".join(screen.buffer[y][x].data
                            for x in range(screen.columns))
                    for y in range(screen.lines)]

        def visible():
            return "\n".join(rows())

        def top():
            found = re.findall(r"LINE_(\d{3})", visible())
            return int(found[0]) if found else None

        def pump(duration=0.02):
            nonlocal output_bytes
            ready, _, _ = select.select([master], [], [], duration)
            if ready:
                data = os.read(master, 65536)
                output_bytes += len(data)
                stream.feed(data)
                value = top()
                if value is not None:
                    trajectory.append((time.monotonic(), value))

        def until(check, label, timeout=8):
            deadline = time.monotonic() + timeout
            while time.monotonic() < deadline:
                pump()
                if check():
                    return
                assert process.poll() is None, (label, visible())
            raise AssertionError((label, visible(), trajectory[-30:]))

        def wait(seconds):
            deadline = time.monotonic() + seconds
            while time.monotonic() < deadline:
                pump()

        def wheel(up, count):
            button = 64 if up else 65
            os.write(master, f"\x1b[<{button};50;10M".encode() * count)

        def cpu_ticks():
            fields = Path(f"/proc/{process.pid}/stat").read_text().split()
            return int(fields[13]) + int(fields[14])

        try:
            until(
                lambda: "MAGUMU" in visible() or "项目信任审查" in visible(),
                "trust admission",
            )
            if "项目信任审查" in visible():
                os.write(master, b"1")
            until(lambda: "MAGUMU" in visible(), "initial")
            # 滚动边界从主界面准入后观测，信任引导由独立回归负责。
            screen.overflows.clear()
            os.write(master, b"scroll trajectory\r")
            until(lambda: "SCROLL_END" in visible(), "local model body")
            # 最终Delta先于完成快照；等待终态后再冻结滚动基线。
            until(lambda: "已完成 local/test" in visible(), "model settled")
            wait(0.3)
            baseline = top()
            assert baseline is not None
            start = len(trajectory)
            wheel(True, 10)
            until(lambda: top() < baseline, "first scroll")
            latencies = []
            draft = ""
            for ch in b"abcdefghijklmnopqrst":
                draft += chr(ch)
                stamp = time.monotonic()
                os.write(master, bytes([ch]))
                until(lambda: any(row.strip() == draft
                                  for row in rows()[-7:]), "input")
                latencies.append((time.monotonic() - stamp) * 1000)
            until(lambda: top() == baseline - 30, "accumulated target")
            wait(0.15)
            positions = [v for _, v in trajectory[start:]]
            distinct = list(dict.fromkeys(positions))
            stopped = top()
            wait(0.2)
            assert top() == stopped, "松手后不能继续播放滚轮动画"
            wheel(False, 10)
            until(lambda: top() == baseline, "return tail")
            wait(0.15)
            # 每个连续输入直接移动三行，反向不抵消旧方向的隐藏目标。
            wheel_latency = []
            for up in [True] * 6 + [False] * 6:
                expected = top() + (-3 if up else 3)
                stamp = time.monotonic()
                wheel(up, 1)
                until(lambda: top() == expected, "instant wheel step")
                wheel_latency.append((time.monotonic() - stamp) * 1000)
            wheel(True, 10)
            until(lambda: top() < baseline, "reverse start")
            reverse_at = top()
            wheel(False, 10)
            until(lambda: top() == baseline, "reverse target")
            assert reverse_at < baseline
            # 切Tab提交离开窗口的累计目标。
            wheel(True, 10)
            until(lambda: top() < baseline, "tab motion start")
            os.write(master, b"\x1b2")
            until(lambda: "TASKS" in visible(), "tasks tab")
            os.write(master, b"\x1b1")
            until(lambda: top() == baseline - 30, "tab finish target")
            wheel(False, 10)
            until(lambda: top() == baseline, "tail after tab")
            # 翻页走全局动作，目标为十个屏幕行。
            os.write(master, b"\x1b[<0;50;10M\x1b[<0;50;10m\x1b[5~")
            until(lambda: top() == baseline - 10, "page up")
            os.write(master, b"\x1b[6~")
            until(lambda: top() == baseline, "page down")
            wheel(True, 10)
            until(lambda: top() < baseline, "resize motion start")
            for columns in [80, 120]:
                screen.resize(lines=35, columns=columns)
                fcntl.ioctl(slave, termios.TIOCSWINSZ,
                            struct.pack("HHHH", 35, columns, 0, 0))
                os.kill(process.pid, signal.SIGWINCH)
                until(lambda: screen.buffer[27][columns - 1].data == "─",
                       "resize geometry")
                until(lambda: top() == baseline - 30, "resize target")
            wheel(False, 10)
            until(lambda: top() == baseline, "tail after resize")
            wait(0.25)
            before_bytes, before_cpu = output_bytes, cpu_ticks()
            wait(0.6)
            idle_bytes = output_bytes - before_bytes
            idle_cpu = cpu_ticks() - before_cpu
            assert idle_bytes == 0, idle_bytes
            assert idle_cpu <= 5, idle_cpu
            assert not screen.overflows, screen.overflows
            assert len(requests) == 1, len(requests)
            ordered = sorted(latencies)
            print(
                json.dumps(
                    {
                        "reduced_motion": reduced,
                        "baseline": baseline,
                        "trajectory": distinct,
                        "reverse_at": reverse_at,
                        "input_p95_ms": round(
                            ordered[math.ceil(len(ordered) * 0.95) - 1], 2
                        ),
                        "input_samples": len(latencies),
                        "wheel_p95_ms": round(sorted(wheel_latency)[
                            math.ceil(len(wheel_latency) * 0.95) - 1], 2),
                        "wheel_samples": len(wheel_latency),
                        "wheel_has_no_tail": True,
                        "idle_output_bytes": idle_bytes,
                        "idle_cpu_ticks_600ms": idle_cpu,
                        "requests": len(requests),
                        "vt_overflows": len(screen.overflows),
                        "tab_finish": True,
                        "page_keys": True,
                        "active_resizes": 2,
                    },
                    ensure_ascii=False,
                )
            )
            os.write(master, b"\x04")
            until(lambda: process.poll() is not None, "exit")
            assert process.returncode == 0
            assert termios.tcgetattr(slave) == original
        finally:
            if process.poll() is None:
                process.kill()
                process.wait()
            os.close(master)
            os.close(slave)
            server.shutdown()
            server.server_close()


def main():
    binary = os.environ.get(
        "MAGUMU_BIN", str(COMMON.parent / "target/debug/magumu")
    )
    with tempfile.TemporaryDirectory(prefix="magumu-smooth-vt-") as directory:
        for reduced in [False, True]:
            run_case(binary, reduced, directory)
    print("PTY PASS: instant wheel, reversal, smooth pages, input, idle, restore")


if __name__ == "__main__":
    main()
