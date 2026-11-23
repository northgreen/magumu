#!/usr/bin/env python3
"""隔离HOME：进程重启后跨agent读事实拒绝原文，原agent精确展开"""

import fcntl
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import pty
import select
import signal
import sqlite3
import struct
import subprocess
import tempfile
import termios
import threading
import time

import pyte

ROOT = Path(__file__).resolve().parents[2]
BINARY = Path(
    os.environ.get(
        "NEXT_AGENTS_TEST_BINARY", str(ROOT / "target/debug/next-agents")
    )
)


class LocalModel(BaseHTTPRequestHandler):
    """跨重启保留夹具请求序号，验证共享事实与原文授权是两条边界。"""

    requests = []
    failure = None
    source = None

    def log_message(self, format: str, *args: object) -> None:
        pass

    def do_POST(self):
        try:
            request = json.loads(
                self.rfile.read(int(self.headers["Content-Length"]))
            )
            index = len(self.requests)
            self.requests.append(request)
            descriptions = request.get("tools", [])
            args = {}

            def name(prefix):
                return next(
                    tool["function"]["name"]
                    for tool in descriptions
                    if tool["function"]["description"].startswith(prefix)
                )

            if index == 0:
                tool = name("独立项目知识库")
                args = {
                    "action": "write",
                    "category": "Architecture",
                    "content": "PTY_PERSISTED_FACT",
                }
            elif index == 2:
                tool = name("检索")
                args = {"query": "PTY_PERSISTED_FACT"}
            elif index == 3:
                results = [
                    json.loads(
                        message["content"][message["content"].index("{") :]
                    )
                    for message in request["messages"]
                    if message["role"] == "tool"
                ]
                results = [result.get("result", result) for result in results]
                search = next(
                    result
                    for result in reversed(results)
                    if "entries" in result
                )
                assert search["entries"][0]["content"] == "PTY_PERSISTED_FACT"
                source = search["entries"][0]["sources"][0]
                type(self).source = source
                tool = name("按稳定message")
                args = {"source": source, "offset": 0, "limit": 8192}
            elif index == 5:
                # 原agent仍有精确来源权限，不依赖已可见事实重复检索。
                tool = name("按稳定message")
                args = {"source": self.source, "offset": 0, "limit": 8192}
            else:
                if index == 4:
                    encoded = json.dumps(request, ensure_ascii=False)
                    assert "Denied" in encoded, "跨agent展开必须显式拒绝"
                    assert (
                        "SEED_USER_ORIGINAL" not in encoded
                    ), "共享事实不得泄露全文"
                if index == 6:
                    assert "SEED_USER_ORIGINAL" in json.dumps(
                        request, ensure_ascii=False
                    )
                tool = None
            if tool:
                delta = {
                    "tool_calls": [
                        {
                            "index": 0,
                            "id": f"knowledge-{index}",
                            "type": "function",
                            "function": {
                                "name": tool,
                                "arguments": json.dumps(args),
                            },
                        }
                    ]
                }
                reason = "tool_calls"
            else:
                marker = {1: "HEADLESS_STORED", 4: "PTY_SHARED_FACT_DENIED"}
                delta = {"content": marker.get(index, "PTY_KNOWLEDGE_RESTORED")}
                reason = "stop"
            frame = {
                "choices": [{"delta": delta, "finish_reason": reason}],
                "usage": {"prompt_tokens": 90, "completion_tokens": 10},
            }
            body = (
                "data: "
                + json.dumps(frame, ensure_ascii=False)
                + "\n\ndata: [DONE]\n\n"
            ).encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            self.wfile.flush()
        except Exception as error:
            type(self).failure = repr(error)
            raise


def main():
    """隔离HOME与持久库重启宿主，按实际HTTP和VT结果核对权限。"""
    server = ThreadingHTTPServer(("127.0.0.1", 0), LocalModel)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        with tempfile.TemporaryDirectory(
            prefix="next-knowledge-pty-"
        ) as temporary:
            root = Path(temporary)
            project = root / "project"
            project.mkdir()
            environment = dict(
                os.environ,
                HOME=str(root / "home"),
                XDG_CONFIG_HOME=str(root / "config"),
                XDG_STATE_HOME=str(root / "state"),
                XDG_CACHE_HOME=str(root / "cache"),
                TERM="xterm-256color",
            )
            config = {
                "version": 2,
                "roles": [
                    {
                        "name": "writer",
                        "system_prompt": "本地知识验收",
                        "tools": ["ctx_memory", "ctx_search", "ctx_expand"],
                        "write": True,
                        "confirm_write": False,
                    }
                ],
                "providers": [
                    {
                        "name": "local",
                        "adapter": "openai-chat-completions",
                        "endpoint": f"http://127.0.0.1:{server.server_port}/v1/chat/completions",
                        "models": [
                            {
                                "name": "fixture",
                                "model": "local",
                                "context_length": 65536,
                                "max_output_tokens": 8192,
                            }
                        ],
                    }
                ],
            }
            path = root / "config.json"
            path.write_text(json.dumps(config), encoding="utf-8")
            journal = root / "history.jsonl"
            command = [
                str(BINARY),
                "--config",
                str(path),
                "--workspace",
                str(project),
                "--journal",
                str(journal),
                "--no-log",
            ]
            first = subprocess.run(
                command + ["--headless", "--prompt", "SEED_USER_ORIGINAL"],
                env=environment,
                text=True,
                capture_output=True,
                timeout=25,
            )
            assert first.returncode == 0, (
                first.stdout,
                first.stderr,
                LocalModel.failure,
            )
            databases = list(
                (root / "state/next-agents/knowledge").glob("*.sqlite3")
            )
            assert len(databases) == 1
            with sqlite3.connect(databases[0]) as db:
                assert db.execute("PRAGMA user_version").fetchone()[0] == 3
                entry = json.loads(
                    db.execute("SELECT payload FROM entries").fetchone()[0]
                )
                assert (
                    entry["id"] == 1
                    and entry["content"] == "PTY_PERSISTED_FACT"
                )
                assert entry["sources"][0]["revision"] == 1
            master, slave = pty.openpty()
            original = termios.tcgetattr(slave)
            fcntl.ioctl(
                slave, termios.TIOCSWINSZ, struct.pack("HHHH", 60, 160, 0, 0)
            )
            screen = pyte.Screen(160, 60)
            stream = pyte.ByteStream(screen)

            def setup():
                os.setsid()
                fcntl.ioctl(0, termios.TIOCSCTTY, 0)

            process = subprocess.Popen(
                command,
                stdin=slave,
                stdout=slave,
                stderr=slave,
                env=environment,
                preexec_fn=setup,
            )

            def visible():
                return "\n".join(
                    "".join(
                        screen.buffer[y][x].data for x in range(screen.columns)
                    )
                    for y in range(screen.lines)
                )

            def pump():
                if select.select([master], [], [], 0.04)[0]:
                    try:
                        stream.feed(os.read(master, 65536))
                    except OSError:
                        pass

            def until(marker):
                deadline = time.monotonic() + 20
                while time.monotonic() < deadline:
                    pump()
                    if marker in visible():
                        return
                    assert process.poll() is None, (
                        marker,
                        visible(),
                        LocalModel.failure,
                    )
                raise AssertionError((marker, visible(), LocalModel.failure))

            try:
                until("Builder")
                # 重启保留writer的可见历史；真实新reader检索尚未见的共享事实。
                os.write(master, b"/agent KnowledgeReader writer\r")
                deadline = time.monotonic() + 20
                while time.monotonic() < deadline:
                    pump()
                    records = journal.read_bytes().splitlines()
                    latest = None
                    for record in reversed(records):
                        try:
                            latest = json.loads(record)
                            break
                        except (json.JSONDecodeError, UnicodeDecodeError):
                            continue
                    if latest is not None and len(latest["agents"]) == 2:
                        sessions = {
                            agent["session"]
                            for agent in latest["agents"].values()
                        }
                        assert len(sessions) == 2
                        reader_id = next(
                            agent["id"]
                            for agent in latest["agents"].values()
                            if agent["name"] == "KnowledgeReader"
                        )
                        break
                else:
                    raise AssertionError(("独立reader未创建", visible()))
                # 磁盘确认可能早于UI Snapshot；先等新agent行，再等切换后的输入标题。
                until(f"{reader_id} KnowledgeReader")
                os.write(master, b"\x1b[1;3B")
                until("KnowledgeReader · local/fixture")
                os.write(
                    master,
                    b"\x1b[200~retrieve persistent project fact\x1b[201~\r",
                )
                until("PTY_SHARED_FACT_DENIED")
                # 正反路径都验证；新reader不能借事实来源打开writer原文。
                records = journal.read_bytes().split(b"\n")[:-1]
                latest = json.loads(records[-1])
                denied = [
                    tool
                    for tool in latest["tools"]
                    if tool["name"] == "ctx_expand"
                ]
                assert denied[-1]["error"] == {
                    "kind": "Knowledge",
                    "detail": "Denied",
                }, denied
                os.write(master, b"\x1b[1;3A")
                until("Builder · local/fixture")
                os.write(
                    master, b"\x1b[200~expand my persisted original\x1b[201~\r"
                )
                until("PTY_KNOWLEDGE_RESTORED")
                assert (
                    len(LocalModel.requests) == 7
                ), "默认关闭的后台不能产生额外HTTP"
                assert LocalModel.failure is None
                os.write(master, b"\x04")
                deadline = time.monotonic() + 10
                while process.poll() is None and time.monotonic() < deadline:
                    pump()
                assert process.poll() == 0, visible()
                assert termios.tcgetattr(slave) == original
                print(
                    "知识PTY通过：独立SQLite、真实重启、稳定事实ID、跨agent事实读取、"
                    "Knowledge(Denied)、原agent精确原文、7次HTTP且零后台请求"
                )
            finally:
                if process.poll() is None:
                    os.killpg(process.pid, signal.SIGKILL)
                    process.wait()
                os.close(master)
                os.close(slave)
    finally:
        server.shutdown()
        server.server_close()


if __name__ == "__main__":
    main()
