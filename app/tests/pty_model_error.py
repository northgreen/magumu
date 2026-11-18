#!/usr/bin/env python3
"""真实终端验证模型请求失败可见，切换模型后能继续对话；仅使用本地 HTTP"""

import fcntl
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import pty
import re
import select
import struct
import subprocess
import tempfile
import termios
import threading
import time

ROOT = Path(__file__).resolve().parents[2]


class Model(BaseHTTPRequestHandler):
    def log_message(self, format, *args):
        pass

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if request["model"] == "invalid-model":
            status = 400
            body = json.dumps(
                {"error": {"message": "Unsupported model name; use valid-model"}}
            ).encode()
            content_type = "application/json"
        else:
            status = 200
            body = (
                "data: "
                + json.dumps({"choices": [{"delta": {"content": "模型已连接"}}]})
                + "\n\ndata: [DONE]\n\n"
            ).encode()
            content_type = "text/event-stream"
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def main():
    server = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        with tempfile.TemporaryDirectory(prefix="next-agents-error-") as directory:
            root = Path(directory)
            endpoint = f"http://127.0.0.1:{server.server_port}/v1/chat/completions"
            config = {
                "version": 2,
                "roles": [
                    {"name": "reader", "system_prompt": "只回复文本", "tools": []}
                ],
                "providers": [{"name":"local","adapter":"openai-chat-completions","endpoint":endpoint,"models":[
                    {"name":"bad","model":"invalid-model","context_length":32768,"max_output_tokens":8192,"output_limit":4096},
                    {"name":"good","model":"valid-model","context_length":32768,"max_output_tokens":8192,"output_limit":4096}
                ]}],
            }
            config_path = root / "config.json"
            config_path.write_text(json.dumps(config))
            journal = root / "session.jsonl"
            master, slave = pty.openpty()
            original = termios.tcgetattr(slave)
            fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 30, 120, 0, 0))

            def setup():
                os.setsid()
                fcntl.ioctl(0, termios.TIOCSCTTY, 0)

            process = subprocess.Popen(
                [
                    str(ROOT / "target/debug/next-agents"),
                    "--config",
                    str(config_path),
                    "--journal",
                    str(journal),
                    "--workspace",
                    directory,
                ],
                stdin=slave,
                stdout=slave,
                stderr=slave,
                preexec_fn=setup,
                env={**os.environ, "TERM": "xterm-256color"},
            )
            output = bytearray()

            def snapshot():
                if not journal.exists():
                    return {}
                for line in reversed(journal.read_bytes().splitlines()):
                    try:
                        return json.loads(line)
                    except json.JSONDecodeError:
                        pass
                return {}

            def visible():
                return re.sub(rb"\x1b\[[0-?]*[ -/]*[@-~]", b"", bytes(output))

            def until(check):
                deadline = time.monotonic() + 8
                while time.monotonic() < deadline:
                    ready, _, _ = select.select([master], [], [], 0.03)
                    if ready:
                        output.extend(os.read(master, 65536))
                    if check():
                        return
                    assert process.poll() is None, output[-2000:]
                raise AssertionError(output[-3000:])

            try:
                until(lambda: b"NEXT / AGENTS" in output)
                os.write(master, "你好\r".encode())
                until(
                    lambda: any(
                        t["state"] == "Failed"
                        for t in snapshot().get("tasks", {}).values()
                    )
                )
                until(
                    lambda: (
                        b"HTTP 400" in visible()
                        and b"Unsupported model name" in visible()
                        and b"FAILED" in visible()
                    )
                )
                failure = next(iter(snapshot()["runs"].values()))["error"]
                assert (
                    failure["kind"] == "ModelHttp"
                    and failure["detail"]["status"] == 400
                )
                assert not snapshot()["tools"], "模型失败测试不应执行工具"
                os.write(master, b"/model local/good\r")
                until(
                    lambda: next(iter(snapshot()["agents"].values()))["model"] == "local/good"
                )
                output.clear()
                os.write(master, "再试\r".encode())
                until(
                    lambda: any(
                        t["state"] == "AwaitingReview"
                        for t in snapshot().get("tasks", {}).values()
                    )
                )
                until(lambda: "模型已连接".encode() in visible())
                assert any(r["state"] == "Failed" for r in snapshot()["runs"].values())
                os.write(master, b"\x04")
                process.wait(timeout=8)
                assert process.returncode == 0
                assert termios.tcgetattr(slave) == original
                print(
                    "PTY PASS: HTTP 400 details visible in conversation -> switch model -> real streamed reply"
                )
            finally:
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
