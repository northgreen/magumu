#!/usr/bin/env python3
"""2026：真实请求用量接线、只读候选及可信ctx命令，全部使用回环模型。"""

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import tempfile
import threading

from presentation_terminal import Terminal


class Model(BaseHTTPRequestHandler):
    calls = 0

    def log_message(self, *_args):
        pass

    def do_POST(self):
        self.rfile.read(int(self.headers["Content-Length"]))
        Model.calls += 1
        data = (
            "data: "
            + json.dumps({"choices": [{"delta": {"content": "CONTEXT_USAGE_VISIBLE"}}]})
            + "\n\n"
            + "data: "
            + json.dumps(
                {
                    "choices": [],
                    "usage": {
                        "prompt_tokens": 1000,
                        "completion_tokens": 10,
                        "prompt_tokens_details": {"cached_tokens": 512},
                    },
                }
            )
            + "\n\n"
            + "data: [DONE]\n\n"
        ).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


def main():
    server = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    worker = threading.Thread(target=server.serve_forever, daemon=True)
    worker.start()
    try:
        with tempfile.TemporaryDirectory(prefix="magumu-ctx-usage-pty-") as folder:
            root = Path(folder)
            config = {
                "roles": [
                    {
                        "name": "reader",
                        "system_prompt": "ctx fixture",
                        "tools": ["ctx_search", "ctx_expand", "ctx_reduce"],
                    }
                ],
                "providers": [
                    {
                        "name": "local",
                        "adapter": "openai-chat-completions",
                        "endpoint": f"http://127.0.0.1:{server.server_port}/generate",
                        "models": [
                            {
                                "model": "local",
                                "context_length": 32768,
                                "max_output_tokens": 2048,
                            }
                        ],
                    }
                ],
            }
            terminal = Terminal(root, config)

            def command(text):
                terminal.send("\x1b[200~" + text + "\x1b[201~")
                terminal.until(lambda: text.strip() in terminal.visible(), "命令草稿")
                terminal.send("\x1b")
                terminal.until(lambda: "斜杠命令" not in terminal.visible(), "候选关闭")
                terminal.send("\r")

            try:
                terminal.until(lambda: "MAGUMU" in terminal.visible(), "启动")
                terminal.submit("CTX_RUNTIME_SENTINEL")
                terminal.until(
                    lambda: "CONTEXT_USAGE_VISIBLE" in terminal.visible(), "回环回复"
                )
                terminal.until(
                    lambda: (
                        "请求估算" in terminal.visible()
                        and "余" in terminal.visible()
                        and "┄" in terminal.visible()
                    ),
                    "真实请求八项用量",
                )
                snapshot = terminal.snapshot()
                records = [
                    record
                    for run in snapshot["runs"].values()
                    for record in run["requests"]
                ]
                usage = records[-1]["context_usage"]
                assert (
                    sum(part["tokens"] for part in usage["segments"]) == usage["input"]
                )
                for width in (48, 80, 120, 160):
                    terminal.resize(width, 60)
                    terminal.until(
                        lambda: "缓存 51.2%" in terminal.visible(),
                        f"{width}列缓存用量保留",
                    )
                    status_row = terminal.visible().splitlines()[-2]
                    assert "余" in status_row and "%" in status_row
                    assert "┄" in status_row
                    assert "已用" not in status_row
                    assert "tokens" not in status_row
                    assert "▁" not in status_row
                    assert "分项占input" not in status_row
                    assert "System:" not in status_row
                    meter = status_row.split("请求估算", 1)[-1]
                    assert meter[meter.index("%") + 1] == " "
                    assert meter[meter.index("余") - 1] == " "
                    assert "上下文 " not in terminal.visible().splitlines()[-1]
                before = Model.calls
                command("/inspect context ")
                terminal.until(
                    lambda: (
                        "输出预留" in terminal.visible()
                        and "Image:" in terminal.visible()
                    ),
                    "候选分项与预算详情",
                )
                terminal.send("\x1b")
                terminal.until(
                    lambda: "只读统一上下文预览" not in terminal.visible(), "关闭检视"
                )
                command('/ctx search {"query":"CTX_RUNTIME_SENTINEL","limit":5}')
                terminal.until(
                    lambda: '"hits"' in terminal.visible(), "ctx共用检索回执"
                )
                assert Model.calls == before == 1
                assert len(terminal.snapshot()["runs"]) == 1
                terminal.close()
                print("PTY上下文八项合计/分段条/预览详情/ctx检索/零额外生成通过")
            finally:
                terminal.dispose()
    finally:
        server.shutdown()
        server.server_close()
        worker.join(timeout=3)


if __name__ == "__main__":
    main()
