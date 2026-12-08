#!/usr/bin/env python3
"""2026：真实终端、回环 HTTP 和 Journal 核对超时转移及推理命令。"""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
import subprocess
from pathlib import Path
import tempfile
import threading
import time
from fixtures.semantic_pty_support import Terminal

ROOT = Path(__file__).resolve().parents[3]
COMMON = Path(subprocess.check_output([
    "git", "-C", str(ROOT), "rev-parse",
    "--path-format=absolute", "--git-common-dir",
], text=True).strip())
BINARY = Path(os.environ.get(
    "MAGUMU_BIN", COMMON.parent / "target/debug/magumu"
))
REQUESTS = []


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        REQUESTS.append(body)
        if body["model"] == "primary-remote":
            time.sleep(0.3)
            return
        response = (
            'data: {"choices":[{"delta":{"content":"MODEL_TRANSFER_OK"}}]}\n\n'
            'data: {"choices":[{"delta":{},"finish_reason":"stop"}]}\n\n'
            'data: [DONE]\n\n'
        ).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(response)))
        self.end_headers()
        self.wfile.write(response)


def submit(terminal, text):
    terminal.send("\x1b[200~" + text + "\x1b[201~")
    terminal.until(lambda: text in terminal.visible(), "草稿可见")
    if text.startswith("/"):
        terminal.until(lambda: "斜杠命令" in terminal.visible(), "候选展开")
        terminal.send("\x1b")
        terminal.until(lambda: "斜杠命令" not in terminal.visible(), "候选关闭")
    terminal.send("\r")


def main():
    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        with tempfile.TemporaryDirectory(prefix="magumu-model-controls-") as directory:
            root = Path(directory)
            project = root / "project"
            (project / ".git").mkdir(parents=True)
            endpoint = f"http://127.0.0.1:{server.server_port}/generate"
            config = {
                "thinking": "low",
                "default_model": "primary/main",
                "roles": [{"name": "fixture", "system_prompt": "fixture", "tools": []}],
                "providers": [
                    {
                        "name": name,
                        "adapter": "openai-chat-completions",
                        "endpoint": endpoint,
                        "timeouts": {"response_headers_ms": 80},
                        "retry": {"failover": ["backup"] if name == "primary" else []},
                        "models": [{
                            "name": "main", "model": remote,
                            "context_length": 32768,
                            "max_output_tokens": limit,
                            "thinking_levels": ["low", "high"],
                        }],
                    }
                    for name, remote, limit in [
                        ("primary", "primary-remote", 1024),
                        ("backup", "backup-remote", 2048),
                    ]
                ],
            }
            terminal = Terminal(root, project, BINARY, config)
            try:
                terminal.until(lambda: terminal.snapshot() and terminal.snapshot()["agents"], "agent 发布")
                submit(terminal, "/thinking high")
                terminal.until(lambda: terminal.snapshot()["agent_thinking"], "独立等级持久化")
                terminal.wait_text("thinking high")
                submit(terminal, "verify transfer")
                terminal.completed(1)
                terminal.wait_text("MODEL_TRANSFER_OK")
                snapshot = terminal.snapshot()
                run = next(iter(snapshot["runs"].values()))
                assert [item["model"] for item in run["requests"]] == ["primary/main", "backup/main"]
                assert run["requests"][1]["parent_request"] == 0
                assert all(item["thinking"] == "high" for item in run["requests"])
                assert next(iter(snapshot["agents"].values()))["model"] == "primary/main"
                assert [item["model"] for item in REQUESTS] == ["primary-remote", "backup-remote"]
                assert [item["max_tokens"] for item in REQUESTS] == [1024, 2048]
                assert all(item["reasoning_effort"] == "high" for item in REQUESTS)
                terminal.close()
                print("PTY thinking/故障转移/实际参数/Journal 父关联/正常退出通过")
            finally:
                terminal.dispose()
    finally:
        server.shutdown()
        server.server_close()
        thread.join()


if __name__ == "__main__":
    main()
