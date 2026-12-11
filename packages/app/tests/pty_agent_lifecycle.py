#!/usr/bin/env python3
"""2026真实PTY：Agent命令、邮件回复、生命周期及零Agent恢复。"""

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading

from fixtures.semantic_pty_support import Terminal, wire_name

ROOT = Path(__file__).resolve().parents[3]
COMMON = Path(
    subprocess.check_output(
        [
            "git",
            "-C",
            str(ROOT),
            "rev-parse",
            "--path-format=absolute",
            "--git-common-dir",
        ],
        text=True,
    ).strip()
)
BINARY = Path(os.environ.get("MAGUMU_BIN", COMMON.parent / "target/debug/magumu"))
BODY = "AGENT_LIFECYCLE_MAIL --literal 'unclosed \\ @missing  "
REPLY = "AGENT_LIFECYCLE_LINKED_REPLY"


def mail_data(value):
    """沿运行时编码数据读取邮件，保留实际发送身份。"""
    if isinstance(value, dict):
        if value.get("kind") == "agent_mail":
            yield value
        for child in value.values():
            yield from mail_data(child)
    elif isinstance(value, list):
        for child in value:
            yield from mail_data(child)
    elif isinstance(value, str):
        for line in value.splitlines():
            try:
                child = json.loads(line)
            except (ValueError, TypeError):
                continue
            if child != value:
                yield from mail_data(child)


class Model:
    """回环模型发送一次带reply_to的真实工具回复，其余请求输出正文。"""

    def __init__(self):
        self.requests = []
        self.replied = False
        self.failure = None
        owner = self

        class Handler(BaseHTTPRequestHandler):
            def do_POST(self):
                try:
                    request = json.loads(
                        self.rfile.read(int(self.headers["Content-Length"]))
                    )
                    owner.requests.append(request)
                    incoming = next(
                        (
                            mail
                            for mail in mail_data(request)
                            if mail.get("text") == BODY
                        ),
                        None,
                    )
                    if incoming is not None and not owner.replied:
                        owner.replied = True
                        tool = next(
                            tool["function"]["name"]
                            for tool in request["tools"]
                            if tool["function"]["name"]
                            in ("agent.send", wire_name("agent.send"))
                        )
                        delta = {
                            "tool_calls": [
                                {
                                    "index": 0,
                                    "id": "lifecycle-reply",
                                    "type": "function",
                                    "function": {
                                        "name": tool,
                                        "arguments": json.dumps(
                                            {
                                                "to": incoming["from_agent"],
                                                "reply_to": incoming["id"],
                                                "text": REPLY,
                                            }
                                        ),
                                    },
                                }
                            ]
                        }
                        reason = "tool_calls"
                    else:
                        delta = {"content": "AGENT_LIFECYCLE_VISIBLE_REPLY"}
                        reason = "stop"
                    frames = [
                        {"choices": [{"delta": delta}]},
                        {"choices": [{"delta": {}, "finish_reason": reason}]},
                    ]
                    body = (
                        "".join(f"data: {json.dumps(frame)}\n\n" for frame in frames)
                        + "data: [DONE]\n\n"
                    ).encode()
                    self.send_response(200)
                    self.send_header("Content-Type", "text/event-stream")
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                except Exception as error:
                    owner.failure = error
                    raise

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
        assert self.failure is None, self.failure


def scenario(root, model):
    project = root / "project"
    project.mkdir()
    config = {
        "default_model": "fixture/local",
        "roles": [
            {
                "name": "fixture",
                "system_prompt": "PTY Agent lifecycle",
                "tools": ["agent.send"],
                "confirm_write": False,
            }
        ],
        "providers": [
            {
                "name": "fixture",
                "adapter": "openai-chat-completions",
                "endpoint": (
                    f"http://127.0.0.1:{model.server.server_port}/v1/chat/completions"
                ),
                "models": [{"model": "local", "context_length": 131072}],
            }
        ],
    }
    terminal = Terminal(root, project, BINARY, config)
    try:
        terminal.until(
            lambda: terminal.snapshot() and terminal.snapshot()["agents"], "初始Agent"
        )
        sender = int(next(iter(terminal.snapshot()["agents"])))

        def snapshot():
            return terminal.snapshot() or {}

        def agent(identity):
            return snapshot().get("agents", {}).get(str(identity))

        def editor():
            terminal.send("\x17i")
            terminal.wait_text("[edit]")

        def submit(command):
            editor()
            terminal.send("\x03")
            terminal.submit(command)

        def query(command, expected):
            submit(command)
            terminal.wait_text(expected)
            terminal.send("\x1b")
            editor()

        submit("/agent create RECEIVER")
        terminal.until(
            lambda: any(
                a["name"] == "RECEIVER" for a in snapshot().get("agents", {}).values()
            ),
            "create checkpoint",
        )
        receiver = next(
            a["id"] for a in snapshot()["agents"].values() if a["name"] == "RECEIVER"
        )
        query("/agent list", f"RECEIVER / #{receiver}")
        query(f"/agent show {receiver}", "History · session")
        assert not snapshot()["runs"]
        submit(f"/agent switch {receiver}")
        terminal.wait_text("RECEIVER")
        submit(f"/agent switch {sender}")
        submit(f"/agent send {receiver} {BODY}")
        terminal.until(
            lambda: any(m["text"] == REPLY for m in snapshot().get("mail", [])),
            "真实邮件回复",
        )
        terminal.until(
            lambda: (
                len(snapshot().get("runs", {})) == 2
                and all(
                    run["state"] == "Completed" for run in snapshot()["runs"].values()
                )
            ),
            "邮件触发双方Run完成",
        )
        mail = next(m for m in snapshot()["mail"] if m["text"] == BODY)
        reply = next(m for m in snapshot()["mail"] if m["text"] == REPLY)
        assert (mail["from"], mail["to"], mail["reply_to"]) == (
            sender,
            receiver,
            None,
        ), mail
        assert (reply["from"], reply["to"], reply["reply_to"]) == (
            receiver,
            sender,
            mail["id"],
        ), reply
        assert any(run["agent"] == receiver for run in snapshot()["runs"].values())
        assert not snapshot()["tasks"]
        submit(f"/agent stop {receiver}")
        terminal.until(
            lambda: (
                agent(receiver)
                and not agent(receiver)["enabled"]
                and str(receiver) not in snapshot()["agent_lifecycle"]
            ),
            "stop排空完成",
        )
        submit(f"/agent start {receiver}")
        terminal.until(lambda: agent(receiver)["enabled"], "start checkpoint")
        previous_session = agent(receiver)["session"]
        submit(f"/agent clear {receiver}")
        terminal.until(
            lambda: agent(receiver)["session"] != previous_session, "clear新会话"
        )
        assert str(previous_session) in snapshot()["sessions"]
        session = agent(receiver)["session"]
        sequence = snapshot()["sequence"]
        submit(f"/agent restart {receiver}")
        terminal.until(
            lambda: (
                snapshot()["sequence"] > sequence
                and agent(receiver)["enabled"]
                and str(receiver) not in snapshot()["agent_lifecycle"]
            ),
            "restart排空完成",
        )
        assert agent(receiver)["session"] == session
        submit(f"/agent switch {receiver}")
        submit(f"/agent destroy {receiver}")
        terminal.until(
            lambda: (
                str(receiver) not in snapshot()["agents"]
                and str(receiver) in snapshot()["retired_agents"]
            ),
            "destroy活动目录移除与历史保留",
        )
        assert str(session) in snapshot()["sessions"]
        query(f"/agent show {receiver}", "status: destroyed")
        for command in [f"/agent destroy {receiver}", "/agent switch 999999"]:
            submit(command)
            terminal.wait_text("agent")
            assert len(snapshot()["agents"]) == 1
        submit(f"/agent switch {sender}")
        submit(f"/agent destroy {sender}")
        terminal.until(lambda: not snapshot()["agents"], "最后一个Agent销毁")
        submit("/agent create REBORN")
        terminal.until(
            lambda: any(a["name"] == "REBORN" for a in snapshot()["agents"].values()),
            "bootstrap编辑器可再次创建",
        )
        query(f"/agent show {sender}", "status: destroyed")
        assert len(snapshot()["runs"]) == 2
        terminal.close()
    finally:
        terminal.dispose()


def main():
    with tempfile.TemporaryDirectory(prefix="magumu-agent-lifecycle-") as tmp:
        model = Model()
        try:
            scenario(Path(tmp), model)
        finally:
            model.close()
    print("Agent lifecycle PTY passed: UI, mail, history, bootstrap")


if __name__ == "__main__":
    main()
