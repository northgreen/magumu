#!/usr/bin/env python3
"""第二批联合验收：缺凭据回退、自定义角色、工作区绝对路径与定点读取。

真实宿主、VT、Journal和回环HTTP共同验证；环境由既有白名单夹具隔离。
"""

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
import subprocess
from pathlib import Path
import tempfile
import threading

from fixtures.semantic_pty_support import Terminal

ROOT = Path(__file__).resolve().parents[3]
COMMON = Path(subprocess.check_output([
    "git", "-C", str(ROOT), "rev-parse",
    "--path-format=absolute", "--git-common-dir",
], text=True).strip())
BINARY = Path(os.environ.get(
    "MAGUMU_BIN", COMMON.parent / "target/debug/magumu"
))
ROLE = "BATCH_TWO_CUSTOM_ROLE_2026"


class ModelServer:
    """脚本模型只记录已发送消息，不接收外部连接或真实凭据。"""

    def __init__(self, source):
        self.source = source
        self.requests = []
        owner = self

        class Handler(BaseHTTPRequestHandler):
            def do_POST(self):
                length = int(self.headers["Content-Length"])
                request = json.loads(self.rfile.read(length))
                owner.requests.append(request)
                if len(owner.requests) == 1:
                    arguments = {
                        "path": str(owner.source),
                        "start_line": 2,
                        "limit": 2,
                    }
                    delta = {
                        "tool_calls": [
                            {
                                "index": 0,
                                "id": "bounded-read",
                                "type": "function",
                                "function": {
                                    "name": "fs.read",
                                    "arguments": json.dumps(arguments),
                                },
                            }
                        ]
                    }
                    reason = "tool_calls"
                else:
                    delta = {"content": "BATCH_TWO_VISIBLE_SUCCESS"}
                    reason = "stop"
                frames = [
                    {"choices": [{"delta": delta}]},
                    {"choices": [{"delta": {}, "finish_reason": reason}]},
                ]
                body = (
                    "".join(f"data: {json.dumps(frame)}\n\n" for frame in frames)
                    + "data: [DONE]\n\n"
                )
                encoded = body.encode()
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Content-Length", str(len(encoded)))
                self.end_headers()
                self.wfile.write(encoded)

            def log_message(self, *_):
                pass

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.thread = threading.Thread(target=self.server.serve_forever)
        self.thread.start()

    def close(self):
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=3)
        assert not self.thread.is_alive()


def scenario(root, include_missing=True):
    """先验证供应商回退，再核对模型实际拿到的读取范围与原始历史。"""
    project = root / "project"
    project.mkdir()
    source = project / "page.txt"
    source.write_text(
        "OUTSIDE_FIRST_SENTINEL\n选中第二行\n选中第三行\nOUTSIDE_LAST_SENTINEL\n"
    )
    model = ModelServer(source)
    endpoint = f"http://127.0.0.1:{model.server.server_port}/v1/chat/completions"
    config = {
        "default_model": "missing/model",
        "roles": [
            {
                "name": "fixture",
                "system_prompt": ROLE,
                "tools": ["fs.read"],
            }
        ],
        "providers": [
            {
                "name": name,
                "adapter": "openai-chat-completions",
                "endpoint": endpoint,
                "models": [{"model": "model", "context_length": 131072}],
                **({"api_key_env": "MAGUMU_ABSENT_BATCH_TWO_KEY"} if missing else {}),
            }
            for name, missing in [("missing", True), ("available", False)]
        ],
    }
    if not include_missing:
        config["providers"] = [config["providers"][1]]
    # 可用性由发送时验证；联合场景明确选择实际执行的模型。
    config["default_model"] = "available/model"
    terminal = Terminal(root, project, BINARY, config)
    try:
        terminal.until(
            lambda: terminal.snapshot() and terminal.snapshot()["agents"],
            "缺密钥仍可进入agent界面",
        )
        agent = next(iter(terminal.snapshot()["agents"].values()))
        assert agent["model"] == "available/model", agent
        terminal.wait_text("[edit]")
        prompt = "读取page.txt的第二至三行"
        terminal.send("\x1b[200~" + prompt + "\x1b[201~")
        terminal.wait_text(prompt)
        terminal.send("\r")
        terminal.wait_text("BATCH_TWO_VISIBLE_SUCCESS")
        terminal.completed(1)
        assert len(model.requests) == 2, "联合场景只允许两次生成请求"
        system = model.requests[0]["messages"][0]["content"]
        assert system.count(ROLE) == 1
        assert model.requests[1]["messages"][0]["content"] == system
        results = [
            message["content"]
            for message in model.requests[1]["messages"]
            if message["role"] == "tool"
        ]
        assert len(results) == 1
        assert "选中第二行" in results[0] and "选中第三行" in results[0]
        assert "OUTSIDE_FIRST_SENTINEL" not in results[0]
        assert "OUTSIDE_LAST_SENTINEL" not in results[0]
        assert source.read_text().startswith("OUTSIDE_FIRST_SENTINEL\n")
        assert len(terminal.snapshot()["tools"]) == 1
        terminal.close()
        print(
            "PTY PASS: explicit model selection, role, "
            "absolute paged read, raw history"
        )
    finally:
        terminal.dispose()
        model.close()


def main():
    with tempfile.TemporaryDirectory(prefix="magumu-batch-two-pty-") as temporary:
        root = Path(temporary)
        if os.environ.get("MAGUMU_BATCH_TWO_ONLY_READ") == "1":
            scenario(root, include_missing=False)
        else:
            scenario(root)


if __name__ == "__main__":
    main()
