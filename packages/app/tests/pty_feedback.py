#!/usr/bin/env python3
"""2026真实PTY：命令列、六点动画、授权静态状态与工具最终秒数。"""

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
import subprocess
from pathlib import Path
import re
import sys
import tempfile
import threading
import time

from fixtures.semantic_pty_support import Terminal

ROOT = Path(__file__).resolve().parents[3]
COMMON = Path(subprocess.check_output([
    "git", "-C", str(ROOT), "rev-parse",
    "--path-format=absolute", "--git-common-dir",
], text=True).strip())
FRAMES = set("⠋⠙⠸⠴⠦⠇")


class Model(BaseHTTPRequestHandler):
    """本地模型停留生成阶段，再调用实际受管子进程。"""

    def log_message(self, *_):
        pass

    def do_POST(self):
        size = int(self.headers["Content-Length"])
        request = json.loads(self.rfile.read(size))
        results = [m for m in request["messages"] if m["role"] == "tool"]
        if results:
            delta = {"content": "FEEDBACK_DONE"}
        else:
            time.sleep(1.5)
            name = next(
                t["function"]["name"]
                for t in request["tools"]
                if t["function"]["name"]
                in ("process.exec", "t_" + "process.exec".encode().hex())
            )
            delta = {
                "tool_calls": [
                    {
                        "index": 0,
                        "id": "feedback-process",
                        "type": "function",
                        "function": {
                            "name": name,
                            "arguments": json.dumps(
                                {
                                    "program": sys.executable,
                                    "args": [
                                        "-c", "import time; time.sleep(3.2)"
                                    ],
                                }
                            ),
                        },
                    }
                ]
            }
        body = (
            "data: "
            + json.dumps({"choices": [{"delta": delta}]})
            + "\n\ndata: [DONE]\n\n"
        ).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def sample(terminal, seconds):
    """采集当前VT屏幕中的帧，调用者选择有限观察窗口。"""
    seen = set()
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        terminal.pump(0.02)
        seen.update(FRAMES.intersection(terminal.visible()))
    return seen


def main():
    server = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        with tempfile.TemporaryDirectory(prefix="magumu-feedback-") as path:
            root = Path(path)
            config = {
                "resources": {"filesystem_floor_bytes": 1048576},
                "roles": [
                    {
                        "name": "worker",
                        "system_prompt": "仅执行测试工具",
                        "tools": ["process.exec"],
                        "execute": True,
                        "confirm_write": True,
                    }
                ],
                "providers": [
                    {
                        "name": "local",
                        "adapter": "openai-chat-completions",
                        "endpoint": (
                            f"http://127.0.0.1:{server.server_port}"
                            "/v1/chat/completions"
                        ),
                        "models": [
                            {
                                "name": "test",
                                "model": "test",
                                "context_length": 32768,
                                "max_output_tokens": 1024,
                            }
                        ],
                    }
                ],
            }
            binary = os.environ.get(
                "MAGUMU_BIN",
                str(COMMON.parent / "target/debug/magumu"),
            )
            terminal = Terminal(root, root, binary, config)
            try:
                terminal.wait_text("MAGUMU")
                terminal.send("\x1bx")
                terminal.send("ui.quit")
                terminal.wait_text("❯ ui.quit")
                terminal.wait_text("退出应用 · ui.quit")
                lines = terminal.visible().splitlines()
                query = next(
                    i for i, row in enumerate(lines) if "❯ ui.quit" in row
                )
                assert "退出应用 · ui.quit" in lines[query]
                assert lines[query].index("❯ ui.quit") < lines[query].index(
                    "退出应用 · ui.quit"
                )
                input_x = lines[query].index("❯ ui.quit")
                input_bg = terminal.screen.buffer[query][input_x].bg
                panel_bg = terminal.screen.buffer[query - 1][input_x].bg
                assert input_bg != panel_bg
                terminal.send("\x1b")
                terminal.submit("执行反馈验证")
                terminal.wait_text("生成中")
                assert len(sample(terminal, 0.7)) >= 3
                terminal.wait_text("等待输入 / 授权")
                assert not sample(terminal, 0.7)
                terminal.submit("/yolo on")
                terminal.wait_text("执行工具")
                terminal.until(
                    lambda: re.search(
                        r"process.exec [12]\.\ds", terminal.visible()
                    ),
                    "长工具持续秒数",
                )
                assert len(sample(terminal, 0.5)) >= 2
                terminal.wait_text("FEEDBACK_DONE")
                terminal.completed(1)
                terminal.wait_text("已完成")
                snapshot = terminal.snapshot()
                tool = snapshot["tools"][0]
                elapsed = tool["finished_ms"] - tool["started_ms"]
                expected = f"{elapsed // 1000}.{elapsed % 1000 // 100}s"
                terminal.wait_text(expected)
                assert not sample(terminal, 0.5)
                terminal.close()
                print(
                    "PTY PASS: 独立输入列；六点帧推进/授权停止；"
                    f"工具秒数推进并保留最终{expected}；终端已恢复"
                )
            finally:
                terminal.dispose()
    finally:
        server.shutdown()
        server.server_close()


if __name__ == "__main__":
    main()
