#!/usr/bin/env python3
"""真实PTY检查相邻会话窗口、Markdown宽字、最后列及缩放，模型仅用回环SSE。"""

import fcntl
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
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
import threading
import time

import pyte
from wcwidth import wcwidth

ROOT = Path(__file__).resolve().parents[3]
COMMON = Path(subprocess.check_output([
    "git", "-C", str(ROOT), "rev-parse",
    "--path-format=absolute", "--git-common-dir",
], text=True).strip())
BODY = "a界Z" * 55
CODE = "let_long_identifier_abcdefghijklmnopqrstuvwxyz界Z" * 3
REPLY = (
    "WRAP_BEGIN\n\n" + BODY + "\n\n"
    "**中文粗体** `inline_code_abcdefghijklmnopqrstuvwxyz界Z`\n\n"
    "```rust\n" + CODE + "\n\tlet second = 42;\n```\n\n"
    "| 字段 | 值 |\n| --- | --- |\n| 表格锚点 | 中文abcdefghijklmnopqrstuvwxyz |\n\n"
    "WRAP_END"
)


class Screen(pyte.Screen):
    """逐次检查真正送到VT的宽字，捕获Ratatui diff跳过邻列后的自动换行。"""

    def __init__(self, columns, lines):
        super().__init__(columns, lines)
        self.overflows = []

    def draw(self, data):
        for char in data:
            width = wcwidth(char)
            if width > 0 and self.cursor.x + width > self.columns:
                self.overflows.append((self.cursor.x, self.cursor.y, char))
            super().draw(char)


def main():
    release = threading.Event()

    class Model(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_POST(self):
            self.rfile.read(int(self.headers["Content-Length"]))
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            payload = {"choices": [{"delta": {"content": REPLY}}]}
            self.wfile.write(("data: " + json.dumps(payload) + "\n\n").encode())
            self.wfile.flush()
            if release.wait(15):
                self.wfile.write(b"data: [DONE]\n\n")
                self.wfile.flush()

    server = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    server.daemon_threads = True
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        with tempfile.TemporaryDirectory(prefix="magumu-wrap-vt-") as directory:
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
            master, slave = pty.openpty()
            original = termios.tcgetattr(slave)
            fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 100, 120, 0, 0))

            def setup():
                os.setsid()
                fcntl.ioctl(0, termios.TIOCSCTTY, 0)

            process = subprocess.Popen(
                [
                    os.environ.get(
                        "MAGUMU_BIN", str(COMMON.parent / "target/debug/magumu")
                    ),
                    "--restrict-project",
                    "--config",
                    str(path),
                    "--workspace",
                    directory,
                    "--journal",
                    str(root / "history.jsonl"),
                    "--no-log",
                ],
                stdin=slave,
                stdout=slave,
                stderr=slave,
                preexec_fn=setup,
                env={**os.environ, "TERM": "xterm-256color"},
            )
            screen = Screen(120, 100)
            stream = pyte.ByteStream(screen)

            def pump():
                ready, _, _ = select.select([master], [], [], 0.02)
                if ready:
                    stream.feed(os.read(master, 65536))

            def drain_current_geometry():
                """缩放前排空已输出的旧尺寸帧，全部字节继续参与溢出检查。"""
                deadline = time.monotonic() + 2
                while time.monotonic() < deadline:
                    if not select.select([master], [], [], 0.1)[0]:
                        return
                    stream.feed(os.read(master, 65536))
                raise AssertionError(("PTY did not become idle", visible()))

            def rows(left=0, right=None):
                return [
                    "".join(
                        screen.buffer[y][x].data
                        for x in range(left, right or screen.columns)
                    )
                    for y in range(screen.lines)
                ]

            def visible():
                return "\n".join(rows())

            last_panes_error = []

            def until(check, label, timeout=10):
                deadline = time.monotonic() + timeout
                while time.monotonic() < deadline:
                    pump()
                    if check():
                        return
                    assert process.poll() is None, (label, visible())
                raise AssertionError(
                    (label, last_panes_error, visible(), screen.overflows)
                )

            def has_both():
                return visible().count("WRAP_END") == 2

            def assert_panes():
                # 每个会话从ASCII锚点定位真实列，避免按字符串索引误算中文列宽。
                anchors = []
                for y in range(screen.lines):
                    for x in range(screen.columns - len("WRAP_BEGIN") + 1):
                        if (
                            "".join(
                                screen.buffer[y][x + i].data
                                for i in range(len("WRAP_BEGIN"))
                            )
                            == "WRAP_BEGIN"
                        ):
                            anchors.append(x)
                assert len(anchors) == 2, (anchors, visible())
                left, right = sorted(anchors)
                divider = right - 1
                for start, end in [(left, divider), (right, screen.columns)]:
                    text = "".join(rows(start, end)).replace(" ", "")
                    assert BODY in text, (start, end, text)
                    assert CODE in text, (start, end, text)
                    assert "WRAP_END" in text
                    for y in range(4, 80):
                        # 边框须仍在真实VT上，宽字diff不能跳过分隔列。
                        assert screen.buffer[y][divider].data == "│", (y, visible())
                assert not screen.overflows, screen.overflows

            def panes_ready():
                # resize会先出现临时旧帧；等待完整内容和分隔线同帧成立。
                try:
                    assert_panes()
                    return True
                except AssertionError as error:
                    last_panes_error[:] = [str(error)]
                    return False

            try:
                until(lambda: "MAGUMU" in visible(), "initial")
                # 普通启动反馈允许终端换行，正文边界检查从首个TUI帧开始。
                screen.overflows.clear()
                os.write(master, b"wrap test\r")
                until(lambda: "WRAP_END" in visible(), "streamed body")
                # 真实鼠标聚焦会话，再通过框架全局窗口前缀分割同一Buffer。
                os.write(master, b"\x1b[<0;60;10M\x1b[<0;60;10m\x17v")
                until(has_both, "adjacent shared conversation")
                assert_panes()
                release.set()
                # 模型收尾会重绘状态行；先观察真实终态，再切换VT的列数。
                until(
                    lambda: visible().count("本轮会话已完成") == 2,
                    "completed before resize",
                )
                for columns in [80, 81, 120, 121]:
                    drain_current_geometry()
                    assert_panes()
                    screen.resize(lines=100, columns=columns)
                    fcntl.ioctl(
                        slave,
                        termios.TIOCSWINSZ,
                        struct.pack("HHHH", 100, columns, 0, 0),
                    )
                    os.kill(process.pid, signal.SIGWINCH)
                    # 右方为无边框窗口，末列属于正文，也必须参与全文断言。
                    until(panes_ready, f"resize {columns}")
                    assert_panes()
                os.write(master, b"\x04")
                # 退出也继续排空PTY，防止终端恢复输出被满缓冲阻塞。
                until(lambda: process.poll() is not None, "shutdown", timeout=8)
                assert process.returncode == 0
                assert termios.tcgetattr(slave) == original
                snapshots = [
                    json.loads(line)
                    for line in (root / "history.jsonl").read_text().splitlines()
                ]
                sessions = snapshots[-1]["sessions"].values()
                assert any(
                    message["content"] == REPLY
                    for session in sessions
                    for message in session["messages"]
                )
                print(
                    "PTY PASS: two windows, four resizes, full Markdown/code, "
                    "zero VT autowrap, exact journal body, terminal restored"
                )
            finally:
                release.set()
                if process.poll() is None:
                    process.kill()
                    process.wait()
                os.close(master)
                os.close(slave)
    finally:
        release.set()
        server.shutdown()
        server.server_close()
        thread.join(timeout=2)


if __name__ == "__main__":
    main()
