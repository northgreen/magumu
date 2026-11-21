#!/usr/bin/env python3
"""持续SSE正文期间真实鼠标滚动，验证历史锚点与回到底部后的完整正文"""

import fcntl
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import pty
import pyte
import select
import struct
import subprocess
import tempfile
import termios
import threading
import time

ROOT = Path(__file__).resolve().parents[2]


def main():
    code = os.environ.get("NEXT_AGENTS_PTY_CODE") == "1"
    resume = threading.Event()
    half = threading.Event()
    finish = threading.Event()

    class Model(BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: object) -> None:
            pass

        def do_POST(self):
            self.rfile.read(int(self.headers["Content-Length"]))
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()

            def emit(text):
                self.wfile.write(
                    (
                        "data: "
                        + json.dumps({"choices": [{"delta": {"content": text}}]})
                        + "\n\n"
                    ).encode()
                )
                self.wfile.flush()

            try:
                if code:
                    emit("```rust\n" + "".join(f'let STREAM_LINE_{i:04} = "中文历史";\n' for i in range(800)))
                else:
                    emit("".join(f"STREAM_LINE_{i:04} 中文历史\n" for i in range(800)))
                assert resume.wait(12)
                for i in range(25):
                    emit(f"LIVE_DELTA_{i:03}\n")
                    time.sleep(0.04)
                half.set()
                assert finish.wait(12)
                emit(("```\n" if code else "") + "STREAM_FINAL_COMPLETE")
                self.wfile.write(b"data: [DONE]\n\n")
                self.wfile.flush()
            except (BrokenPipeError, ConnectionResetError):
                pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    server.daemon_threads = True
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        with tempfile.TemporaryDirectory(prefix="next-stream-scroll-") as directory:
            root = Path(directory)
            config = {
                "version": 2,
                "roles": [
                    {"name": "reviewer", "system_prompt": "stream test", "tools": []}
                ],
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
            journal = root / "history.jsonl"
            master, slave = pty.openpty()
            original = termios.tcgetattr(slave)
            fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 35, 120, 0, 0))

            def setup():
                os.setsid()
                fcntl.ioctl(0, termios.TIOCSCTTY, 0)

            process = subprocess.Popen(
                [
                    str(ROOT / "target/debug/next-agents"),
                    "--config",
                    str(path),
                    "--workspace",
                    directory,
                    "--journal",
                    str(journal),
                    "--log-dir",
                    str(root / "logs"),
                ],
                stdin=slave,
                stdout=slave,
                stderr=slave,
                preexec_fn=setup,
                env={**os.environ, "TERM": "xterm-256color"},
            )
            screen = pyte.Screen(120, 35)
            stream = pyte.ByteStream(screen)

            def visible():
                return "\n".join(screen.display)

            def pump():
                ready, _, _ = select.select([master], [], [], 0.02)
                if ready:
                    stream.feed(os.read(master, 65536))

            def until(check):
                deadline = time.monotonic() + 10
                while time.monotonic() < deadline:
                    pump()
                    if check():
                        return
                    assert process.poll() is None, visible()
                raise AssertionError(visible())

            def anchors():
                return [
                    line.split("STREAM_LINE_", 1)[1][:4]
                    for line in screen.display
                    if "STREAM_LINE_" in line
                ]

            try:
                until(lambda: "NEXT / AGENTS" in visible())
                os.write(master, b"stream output\r")
                until(lambda: "STREAM_LINE_0799" in visible())
                if code:
                    assert any(cell.fg == "c6a0de" for row in screen.buffer.values() for cell in row.values()), "代码关键字应有Tree-sitter语义着色"
                bottom = anchors()
                for _ in range(30):
                    os.write(master, b"\x1b[<65;60;12M")
                    pump()
                    assert anchors() == bottom, "底部继续滚动不能先越界再回弹"
                for _ in range(12):
                    os.write(master, b"\x1b[<64;60;12M")
                    pump()
                until(lambda: bool(anchors()) and anchors()[-1] != "0799")
                # 等待已收到的滚动事件显示完，记录历史锚点，再继续流式输出
                deadline = time.monotonic() + 0.3
                while time.monotonic() < deadline:
                    pump()
                before = anchors()
                resume.set()
                if code:
                    started = time.monotonic()
                    # 测单个真实按键到输入窗口显示，避免把批量字符吞吐误当成单键延迟
                    os.write(master, "響".encode())
                    until(lambda: any("響" in line for line in screen.display[-6:]))
                    print(f"PTY CODE input_to_screen_ms={(time.monotonic()-started)*1000:.1f}")
                until(half.is_set)
                deadline = time.monotonic() + 0.3
                while time.monotonic() < deadline:
                    pump()
                assert anchors() == before, (before, anchors(), visible())
                finish.set()
                for _ in range(80):
                    os.write(master, b"\x1b[<65;60;12M")
                    pump()
                until(lambda: "STREAM_FINAL_COMPLETE" in visible())
                state = json.loads(journal.read_text().splitlines()[-1])
                reply = next(iter(state["runs"].values()))["text"]
                assert all(f"LIVE_DELTA_{i:03}" in reply for i in range(25))
                assert "STREAM_LINE_0000" in reply and reply.endswith(
                    "STREAM_FINAL_COMPLETE"
                )
                os.write(master, b"\x04")
                process.wait(timeout=8)
                assert process.returncode == 0
                assert termios.tcgetattr(slave) == original
                print(
                    "PTY PASS: continuous SSE -> mouse scroll keeps historical anchor -> all deltas and final text intact -> terminal restored"
                )
            finally:
                resume.set()
                finish.set()
                if process.poll() is None:
                    process.kill()
                    process.wait()
                os.close(master)
                os.close(slave)
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=2)


if __name__ == "__main__":
    main()
