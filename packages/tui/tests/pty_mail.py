#!/usr/bin/env python3
"""2026邮件真实PTY：回环工具投递、自动接收、线程、折叠与全局动作。

MAGUMU_BIN=/absolute/path/magumu python3 packages/tui/tests/pty_mail.py
"""

import json
import os
from pathlib import Path
import sys
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from wcwidth import wcswidth

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "packages/app/tests/fixtures"))
from semantic_pty_support import Terminal

BODY = (
    "MAIL_BEGIN\n\n- 检查 `src/main.rs`\n- 保留路径与分段\n\n"
    "```rust\nlet mail_fixture = 2026;\n```\n\n"
    + "\n".join(f"邮件正文 {i:02}" for i in range(12))
    + "\nMAIL_END"
)


def content_tab(terminal, title):
    """从实际页签行取列坐标，使用真实鼠标切换内容。"""
    target = None
    for y, line in enumerate(terminal.visible().splitlines()):
        if ("● " in line or "○ " in line) and title in line:
            target = (wcswidth(line[:line.index(title)]), y)
            break
    assert target is not None, terminal.visible()
    x, y = target
    terminal.send(f"\x1b[<0;{x + 1};{y + 1}M\x1b[<0;{x + 1};{y + 1}m")


def assert_input_has_no_tab_bar(terminal):
    """输入窗保留正文，隐藏其单个内容标签。"""
    bottom = "\n".join(terminal.visible().splitlines()[-9:])
    assert "● 输入" not in bottom and "○ 输入" not in bottom, bottom


def run(binary):
    observations = []
    identities = {}
    terminal = None

    class Model(BaseHTTPRequestHandler):
        def log_message(self, *_args):
            pass

        def do_POST(self):
            request = json.loads(
                self.rfile.read(int(self.headers["Content-Length"]))
            )
            observations.append(request)
            tools = {
                tool["function"]["name"] for tool in request.get("tools", [])
            }
            send = "agent.send"
            if send not in tools:
                send = "t_" + send.encode().hex()
            messages = [
                message
                for message in request["messages"]
                if not message.get("content", "").startswith(
                    "Runtime context ("
                )
            ]
            last = messages[-1] if messages else {}
            content = last.get("content", "")
            arguments = None
            if (last.get("role") == "user" and "MAKE_MAIL" in content
                    and not identities.get("sent")):
                identities["sent"] = True
                arguments = {"to": identities["receiver"], "text": BODY}
            elif (any("agent_mail" in message.get("content", "")
                      and "MAIL_BEGIN" in message.get("content", "")
                      for message in request["messages"])
                  and not identities.get("replied")):
                identities["replied"] = True
                mail = next(
                    item
                    for item in terminal.snapshot()["mail"]
                    if item["text"] == BODY
                )
                arguments = {
                    "to": identities["sender"],
                    "reply_to": mail["id"],
                    "text": "MAIL_REPLY · 已检查 src/main.rs",
                }
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            if arguments is not None:
                assert send in tools, ("agent.send missing", sorted(tools))
                delta = {
                    "tool_calls": [
                        {
                            "index": 0,
                            "id": f"mail-fixture-{len(observations)}",
                            "type": "function",
                            "function": {
                                "name": send,
                                "arguments": json.dumps(
                                    arguments, ensure_ascii=False
                                ),
                            },
                        }
                    ]
                }
            else:
                delta = {"content": "MAIL_PROCESSED"}
            data = json.dumps(
                {"choices": [{"delta": delta}]}, ensure_ascii=False
            )
            self.wfile.write(
                ("data: " + data + "\n\ndata: [DONE]\n\n").encode()
            )
            self.wfile.flush()

    server = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    server.daemon_threads = True
    worker = threading.Thread(target=server.serve_forever, daemon=True)
    worker.start()
    try:
        with tempfile.TemporaryDirectory(
            prefix="magumu-mail-pty-"
        ) as temporary:
            root = Path(temporary)
            project = root / "project"
            project.mkdir()
            config = {
                "roles": [
                    {
                        "name": role,
                        "system_prompt": "local mail fixture",
                        "tools": ["agent.send"],
                    }
                    for role in ["implementer", "reviewer"]
                ],
                "providers": [
                    {
                        "name": "local",
                        "adapter": "openai-chat-completions",
                        "endpoint": (
                            f"http://127.0.0.1:{server.server_port}/generate"
                        ),
                        "models": [
                            {
                                "name": "mail",
                                "model": "fixture",
                                "context_length": 32768,
                            }
                        ],
                    }
                ],
            }
            terminal = Terminal(root, project, binary, config)
            try:
                terminal.wait_text("MAGUMU")
                terminal.until(
                    lambda: bool(terminal.snapshot().get("agents")),
                    "default agent",
                )
                first = next(iter(terminal.snapshot()["agents"].values()))
                identities["receiver"] = first["id"]
                terminal.submit("/agent MailSender reviewer local/mail")
                terminal.until(
                    lambda: len(terminal.snapshot()["agents"]) == 2,
                    "sender agent",
                )
                second = next(
                    agent
                    for agent in terminal.snapshot()["agents"].values()
                    if agent["id"] != first["id"]
                )
                identities["sender"] = second["id"]
                terminal.wait_text("MailSender")
                assert_input_has_no_tab_bar(terminal)
                terminal.send("\x1b[1;3B")
                terminal.wait_text("[edit] MailSender")
                terminal.submit("MAKE_MAIL")
                terminal.until(
                    lambda: len(terminal.snapshot().get("mail", [])) == 2,
                    "real agent.send and reply_to",
                )
                terminal.until(
                    lambda: all(
                        mail["delivery"]["state"] == "delivered"
                        for mail in terminal.snapshot()["mail"]
                    ),
                    "both messages delivered to actual model requests",
                )
                terminal.until(
                    lambda: all(
                        run["state"] == "Completed"
                        for run in terminal.snapshot()["runs"].values()
                    ),
                    "mail runs completed",
                )
                original, reply = terminal.snapshot()["mail"]
                assert original["from"] == identities["sender"], original
                assert original["to"] == identities["receiver"], original
                assert original["text"] == BODY, original
                assert reply["from"] == identities["receiver"], reply
                assert reply["to"] == identities["sender"], reply
                assert reply["reply_to"] == original["id"], reply
                assert reply["text"] == "MAIL_REPLY · 已检查 src/main.rs", reply
                terminal.wait_text("MAIL_PROCESSED")
                conversation = terminal.visible()
                assert "Agent 邮件 ·" not in conversation, conversation
                assert "展开全文" not in conversation, conversation
                assert_input_has_no_tab_bar(terminal)
                # 邮件只在独立内容页展示，通过可见页签点击打开。
                content_tab(terminal, "邮件")
                terminal.wait_text("展开全文")
                assert "MAIL_END" not in terminal.visible(), terminal.visible()
                assert "MAKE_MAIL" not in terminal.visible(), terminal.visible()
                terminal.send("\x1bx")
                terminal.send("ui.mail.toggle")
                terminal.wait_text("展开或收起邮件")
                terminal.send("\r")
                terminal.until(
                    lambda: "MAIL_END" in terminal.visible(),
                    "expanded Markdown body",
                )
                expanded = terminal.visible()
                assert "MAIL_REPLY" in expanded, expanded
                assert "处理轮次已完成" in expanded, expanded
                assert "let mail_fixture = 2026;" in expanded, expanded
                assert "```rust" not in expanded, expanded
                mail_id = next(
                    mail["id"]
                    for mail in terminal.snapshot()["mail"]
                    if mail["text"] == BODY
                )
                terminal.send("\x1bx")
                terminal.send(f'ui.mail.toggle :: {{"mail":{mail_id}}}')
                terminal.wait_text("展开或收起邮件")
                terminal.send("\r")
                terminal.until(
                    lambda: "展开全文" in terminal.visible()
                    and "MAIL_END" not in terminal.visible(),
                    "explicit ID collapse",
                )
                assert "MAIL_END" not in terminal.visible(), terminal.visible()
                assert "MAIL_REPLY" in terminal.visible(), terminal.visible()
                # 回到会话后邮件不再占正文，键盘仍能切回邮件并恢复折叠。
                content_tab(terminal, f"会话 {identities['sender']}")
                terminal.wait_text("MAKE_MAIL")
                terminal.until(
                    lambda: "Agent 邮件 ·" not in terminal.visible(),
                    "conversation excludes mail threads",
                )
                terminal.send("\x1b[1;3D")
                terminal.wait_text("展开全文")
                assert "MAIL_END" not in terminal.visible(), terminal.visible()
                assert_input_has_no_tab_bar(terminal)
                # 从原输入窗口打开邮件，焦点与尚未发送的草稿继续保留。
                terminal.send("\x17i")
                terminal.wait_text("[edit] MailSender")
                terminal.send("MAIL_DRAFT_RETAINED")
                terminal.wait_text("MAIL_DRAFT_RETAINED")
                terminal.send("\x1bx")
                terminal.send("ui.mail.open")
                terminal.wait_text("查看 Agent 邮件")
                terminal.send("\r")
                terminal.wait_text("[edit] MailSender")
                terminal.wait_text("Agent 邮件 ·")
                assert "MAIL_DRAFT_RETAINED" in terminal.visible()
                assert_input_has_no_tab_bar(terminal)
                assert len(observations) >= 4, len(observations)
                terminal.close()
                print(
                    "PTY PASS: actual send -> idle receiver Run -> "
                    "mail tab -> Markdown expand -> explicit-ID collapse -> "
                    "conversation/tab keys -> hidden input tabs -> restore"
                )
            finally:
                terminal.dispose()
    finally:
        server.shutdown()
        server.server_close()
        worker.join(timeout=3)


if __name__ == "__main__":
    run(
        Path(
            os.environ.get("MAGUMU_BIN", ROOT / "target/debug/magumu")
        ).resolve()
    )
