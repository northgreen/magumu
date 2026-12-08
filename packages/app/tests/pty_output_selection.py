#!/usr/bin/env python3
"""2026年真实VT：源选区高亮、OSC52字节、源码复制与原生选择切换。"""

import base64
import fcntl
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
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
from wcwidth import wcswidth
from fixtures.semantic_pty_support import environment as isolated_environment

ROOT = Path(__file__).resolve().parents[3]
COMMON = Path(subprocess.check_output([
    "git", "-C", str(ROOT), "rev-parse",
    "--path-format=absolute", "--git-common-dir",
], text=True).strip())
BINARY = Path(os.environ.get(
    "MAGUMU_BIN", COMMON.parent / "target/debug/magumu"
))
BODY = "## 标题 **粗体**\n\n```rust\n  COPY_ANCHOR 中文é\n    let value = 7;\n```\n"


class Model(BaseHTTPRequestHandler):
    def log_message(self, *_args):
        pass

    def do_POST(self):
        self.rfile.read(int(self.headers["Content-Length"]))
        self.server.requests += 1
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        value = {"choices": [{"delta": {"content": BODY}}]}
        self.wfile.write(("data: " + json.dumps(value) + "\n\n").encode())
        self.wfile.write(b"data: [DONE]\n\n")
        self.wfile.flush()


class Session:
    """每次启动独立配置、Journal、HOME和PTY，回收所有后台资源。"""

    def __init__(self, root, endpoint, osc52):
        self.root = root
        self.master, self.slave = pty.openpty()
        self.original = termios.tcgetattr(self.slave)
        self.resize(100, 32)
        config = {
            "roles": [{"name": "reviewer", "system_prompt": "local test", "tools": []}],
            "clipboard": {"osc52": osc52},
            "providers": [
                {
                    "name": "local",
                    "adapter": "openai-chat-completions",
                    "endpoint": endpoint,
                    "models": [
                        {"name": "fake", "model": "fake", "context_length": 32768}
                    ],
                }
            ],
        }
        path = root / "config.json"
        path.write_text(json.dumps(config), encoding="utf-8")
        environment = isolated_environment(root)
        environment.pop("DISPLAY", None)
        environment.pop("WAYLAND_DISPLAY", None)

        def child():
            os.setsid()
            fcntl.ioctl(0, termios.TIOCSCTTY, 0)

        self.process = subprocess.Popen(
            [
                str(BINARY),
                "--restrict-project",
                "--config",
                str(path),
                "--workspace",
                str(root),
                "--journal",
                str(root / "journal.jsonl"),
                "--no-log",
            ],
            stdin=self.slave,
            stdout=self.slave,
            stderr=self.slave,
            cwd=root,
            env=environment,
            preexec_fn=child,
        )
        self.bytes = bytearray()
        self.screen = pyte.Screen(100, 32)
        self.stream = pyte.ByteStream(self.screen)

    def resize(self, width, height):
        fcntl.ioctl(
            self.slave, termios.TIOCSWINSZ, struct.pack("HHHH", height, width, 0, 0)
        )
        if hasattr(self, "process"):
            self.screen.resize(height, width)
            os.kill(self.process.pid, signal.SIGWINCH)

    def pump(self):
        if select.select([self.master], [], [], 0.03)[0]:
            try:
                chunk = os.read(self.master, 262144)
                self.bytes.extend(chunk)
                self.stream.feed(chunk)
            except OSError:
                pass

    def visible(self):
        # 宽字续格的数据为空；直接读取真实单元格，保留原VT坐标。
        return "\n".join(
            "".join(self.screen.buffer[y][x].data
                    for x in range(self.screen.columns))
            for y in range(self.screen.lines)
        )

    def until(self, check, label):
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline:
            self.pump()
            if check():
                return
            assert self.process.poll() is None, (
                label,
                self.visible(),
                self.bytes[-2000:],
            )
        raise AssertionError((label, self.visible(), self.bytes[-2000:]))

    def send(self, text):
        os.write(self.master, text.encode())

    def location(self, token):
        for y, row in self.screen.buffer.items():
            for x in range(self.screen.columns):
                if not row[x].data:
                    continue
                text = "".join(
                    row[column].data for column in range(x, self.screen.columns)
                )
                if text.startswith(token):
                    return x, y
        raise AssertionError((token, self.visible()))

    def drag(self, token, length):
        x, y = self.location(token)
        width = wcswidth(token[:length])
        assert width > 0
        self.send(f"\x1b[<0;{x + 1};{y + 1}M")
        self.send(f"\x1b[<32;{x + width};{y + 1}M")
        self.send(f"\x1b[<0;{x + width};{y + 1}m")
        return x, y

    def copies(self):
        matches = re.findall(rb"\x1b\]52;c;([A-Za-z0-9+/=]*)\x07", self.bytes)
        return [base64.b64decode(payload).decode() for payload in matches]

    def close(self):
        if self.process.poll() is None:
            self.send("\x04")
            deadline = time.monotonic() + 10
            while self.process.poll() is None and time.monotonic() < deadline:
                self.pump()
        try:
            assert self.process.poll() == 0, self.visible()
            assert termios.tcgetattr(self.slave) == self.original
        finally:
            if self.process.poll() is None:
                os.killpg(self.process.pid, signal.SIGKILL)
                self.process.wait()
            os.close(self.master)
            os.close(self.slave)


def scenario(root, endpoint, enabled):
    root.mkdir()
    session = Session(root, endpoint, enabled)
    try:
        session.until(lambda: "MAGUMU" in session.visible(), "初始画面")
        session.send("生成固定输出\r")
        session.until(lambda: "COPY_ANCHOR" in session.visible(), "本地模型固定输出")
        session.until(lambda: "本轮会话已完成" in session.visible(), "模型终态")
        x, y = session.drag("COPY_ANCHOR", len("COPY_ANCHOR"))
        session.until(
            lambda: all(
                session.screen.buffer[y][x + i].reverse
                for i in range(len("COPY_ANCHOR"))
            ),
            "精确源字素高亮格",
        )
        session.send("y")
        if not enabled:
            session.until(
                lambda: "Unavailable" in session.visible(), "无后端显式领域错误"
            )
            assert not session.copies()
            assert session.screen.buffer[y][x].reverse, "失败应保留选区"
            return
        session.until(lambda: session.copies() == ["COPY_ANCHOR"], "OSC52精确复制字节")
        session.resize(82, 28)
        session.until(lambda: "COPY_ANCHOR" in session.visible(), "resize源锚点")
        session.send("y")
        session.until(lambda: len(session.copies()) == 2, "resize再次复制")
        assert session.copies()[-1] == "COPY_ANCHOR"
        session.send("\x1b")
        session.until(
            lambda: "已退出输出选择" in session.visible(),
            "Esc清除上一个源选区",
        )
        heading_x, heading_y = session.drag("标题", 2)
        session.until(
            lambda: session.screen.buffer[heading_y][heading_x].reverse,
            "标题新选区已生效",
        )
        session.send("Y")
        session.until(lambda: len(session.copies()) == 3, "显式复制Markdown源码")
        assert session.copies()[-1] == "## 标题 **粗体**", session.copies()
        session.until(lambda: "已复制源码" in session.visible(), "源码复制受管回执完成")
        session.send("\x1b")
        session.until(lambda: "已退出输出选择" in session.visible(), "关闭标题选区")
        before = bytes(session.bytes)
        session.send("\x1bm")
        session.until(
            lambda: b"\x1b[?1000l" in bytes(session.bytes)[len(before) :],
            "关闭鼠标捕获启用终端原生选择",
        )
        session.send("\x1bm")
        session.until(lambda: "应用鼠标选择已启用" in session.visible(), "恢复应用鼠标")
        # 观测一批真实按键的端到端可见响应，不把机器速度设为功能门槛。
        x, y = session.drag("COPY_ANCHOR", 2)
        session.until(lambda: session.screen.buffer[y][x + 1].reverse,
                      "批量按键前选区已建立")
        session.send("h")
        session.until(lambda: session.screen.buffer[y][x].reverse
                      and not session.screen.buffer[y][x + 1].reverse,
                      "键盘收缩为单字素选区")
        started = time.monotonic()
        session.send("l" * 8 + "h" * 8 + "y")
        session.until(lambda: len(session.copies()) == 4, "批量选择按键可见完成")
        assert session.copies()[-1] == "C"
        print(
            f"输出选区PTY按键17次到复制完成：{(time.monotonic() - started) * 1000:.1f}ms"
        )
    finally:
        session.close()


def main():
    server = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    server.requests = 0
    worker = threading.Thread(target=server.serve_forever, daemon=True)
    worker.start()
    try:
        with tempfile.TemporaryDirectory(prefix="magumu-selection-") as directory:
            endpoint = f"http://127.0.0.1:{server.server_port}/generate"
            scenario(Path(directory) / "enabled", endpoint, True)
            scenario(Path(directory) / "disabled", endpoint, False)
        assert server.requests == 2, "选择与复制禁止触发额外模型请求"
        print("输出选区PTY通过：高亮格/字节/resize/Markdown源码/失败保留/原生选择/恢复")
    finally:
        server.shutdown()
        server.server_close()
        worker.join(timeout=3)


if __name__ == "__main__":
    main()
