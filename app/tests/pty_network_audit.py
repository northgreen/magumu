#!/usr/bin/env python3
"""2026：真实HTTP/PTY审计正文、分页、导出、零额外请求及日志关闭隔离。"""

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import tempfile
import threading
import time

from presentation_terminal import Terminal

SECRET = "REGISTERED_AUDIT_SENTINEL"


class Model(BaseHTTPRequestHandler):
    calls = 0
    received = None

    def log_message(self, *_args):
        pass

    def do_POST(self):
        assert self.headers["Authorization"] == "Bearer " + SECRET
        Model.received = json.loads(
            self.rfile.read(int(self.headers["Content-Length"]))
        )
        Model.calls += 1
        text = "AUDIT_REPLY_VISIBLE " + SECRET + " " + "A" * 20000 + " AUDIT_TAIL"
        frame = json.dumps({"choices": [{"delta": {"content": text}}]})
        data = ("data: " + frame + "\n\ndata: [DONE]\n\n").encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        split = data.index(SECRET.encode()) + 8
        self.wfile.write(data[:split])
        self.wfile.flush()
        time.sleep(0.02)
        self.wfile.write(data[split:])


def main():
    server = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    worker = threading.Thread(target=server.serve_forever, daemon=True)
    worker.start()
    try:
        with tempfile.TemporaryDirectory(prefix="magumu-network-audit-pty-") as folder:
            root = Path(folder)
            config = {
                "roles": [
                    {"name": "reader", "system_prompt": "audit fixture", "tools": []}
                ],
                "network_audit": {
                    "mode": "required",
                    "capture": {"enabled": True, "mode": "body", "purposes": ["chat"]},
                },
                "providers": [
                    {
                        "name": "local",
                        "adapter": "openai-chat-completions",
                        "endpoint": f"http://127.0.0.1:{server.server_port}/generate",
                        "api_key_env": "AUDIT_TEST_KEY",
                        "models": [
                            {
                                "model": "ordinary-audit-model",
                                "context_length": 65536,
                                "max_output_tokens": 8192,
                            }
                        ],
                    }
                ],
            }
            terminal = Terminal(
                root,
                config,
                extra_args=("--no-log",),
                extra_env={"AUDIT_TEST_KEY": SECRET},
            )

            def command(text, marker):
                # 参数菜单默认没有主动选择，正常提交无需Esc。
                # 菜单本已关闭时，旧的否定谓词无法确认Esc已被终端消费，
                # 紧接的Enter可能组合成Alt+Enter，改变测试发送的按键语义。
                terminal.submit(text)
                terminal.until(lambda: marker in terminal.visible(), text)

            def close_inspection():
                terminal.send("\x1b")
                terminal.until(
                    lambda: "网络审计 请求" not in terminal.visible(), "关闭检视"
                )

            def records():
                return list(root.glob("state/**/network-audit/1.json"))

            try:
                terminal.until(lambda: "MAGUMU" in terminal.visible(), "启动")
                terminal.submit("AUDIT_USER_VISIBLE")
                terminal.until(
                    lambda: (
                        bool(records())
                        and json.loads(records()[0].read_text())["finished_ms"]
                        is not None
                    ),
                    "真实HTTP终态落盘",
                )
                metadata = json.loads(records()[0].read_text())
                assert metadata["outcome"] == "Completed", metadata
                assert metadata["body_parts"] >= 3, metadata
                assert not metadata["gap"], metadata
                source = metadata["start"]["correlation"]
                snapshot = terminal.snapshot()
                terminal.until(lambda: bool(terminal.snapshot().get("runs")), "真实Run")
                snapshot = terminal.snapshot()
                run_id, run = next(iter(snapshot["runs"].items()))
                assert source["run"] == int(run_id)
                assert source["agent"] in [a["id"] for a in snapshot["agents"].values()]
                # 普通输入关联ConversationTurn，显式任务目录保持空。
                assert source["subject"] == run["subject"]
                turn_id = source["subject"]["ConversationTurn"]
                assert turn_id in [t["id"] for t in snapshot["turns"].values()]
                assert source["task"] is None
                assert not snapshot["tasks"]
                assert source["session"] in [
                    s["id"] for s in snapshot["sessions"].values()
                ]
                assert source["request"] is not None and source["attempt"] == 1
                assert "AUDIT_USER_VISIBLE" in json.dumps(Model.received)
                before = Model.calls
                command("/inspect network ", "网络审计 请求列表")
                terminal.until(lambda: "attempt=1" in terminal.visible(),
                               "请求列表真实attempt行已渲染")
                close_inspection()
                command("/inspect network list 1 ", "网络审计 请求列表")
                close_inspection()
                chunks = sorted(
                    (records()[0].parent / "bodies/1").iterdir(),
                    key=lambda path: int(path.name),
                )
                response = next(
                    json.loads(path.read_text())["index"]
                    for path in chunks
                    if json.loads(path.read_text())["direction"] == "Response"
                )
                started = time.monotonic()
                command(f"/inspect network body 1 {response} ", "AUDIT_REPLY_VISIBLE")
                assert time.monotonic() - started < 3, "正文分页超过3秒"
                assert "[REDACTED]" in terminal.visible()
                close_inspection()
                command(
                    f"/inspect network body 1 {response + 1} ",
                    f"结构投影页={response + 1}",
                )
                close_inspection()
                destination = root / "audit-export.jsonl"
                command(
                    f"/inspect network export 1 {destination} ", "网络审计脱敏导出完成"
                )
                exported = destination.read_text()
                assert "AUDIT_USER_VISIBLE" in exported
                assert "AUDIT_REPLY_VISIBLE" in exported
                assert "AUDIT_TAIL" in exported
                assert SECRET not in exported
                assert destination.stat().st_mode & 0o777 == 0o600
                for path in records()[0].parent.rglob("*"):
                    if path.is_file() and path.name != "audit.lock":
                        assert SECRET.encode() not in path.read_bytes()
                assert not list(root.glob("log/diagnostic*")), "--no-log仍写诊断"
                assert Model.calls == before == 1, "检视/分页/导出触发了额外HTTP"
                terminal.close()
                print(
                    "PTY PASS: real HTTP + identity + body pages + redacted export + no-log + terminal restore"
                )
            finally:
                terminal.dispose()
    finally:
        server.shutdown()
        server.server_close()
        worker.join(timeout=3)


if __name__ == "__main__":
    main()
