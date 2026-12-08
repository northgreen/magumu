#!/usr/bin/env python3
"""2026 请求级插话：真实 Linux PTY、回环 SSE 和原 Journal 恢复。"""

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import secrets
import signal
import tempfile
import threading
import time

from pty_collaboration import Terminal, request_counts, snapshot


class ModelServer(ThreadingHTTPServer):
    daemon_threads = True

    def __init__(self, prefix):
        super().__init__(("127.0.0.1", 0), Handler)
        self.prefix = prefix
        self.requests = []
        self.errors = []
        self.lock = threading.Lock()
        self.first_ready = threading.Event()
        self.second_started = threading.Event()
        self.first_closed = threading.Event()
        # 两次绝对用量使用分离区间，避免随机碰撞。
        self.usage = [
            {"input": secrets.randbelow(200) + base,
             "output": secrets.randbelow(50) + base,
             "cache_read": None, "cache_write": None, "reasoning": None}
            for base in (100, 500)
        ]

    def check(self):
        assert not self.errors, "SSE 夹具失败：" + repr(self.errors)
        assert len(self.requests) <= 2, self.requests


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_args):
        pass

    def event(self, value):
        self.wfile.write(("data: " + json.dumps(value) + "\n\n").encode())
        self.wfile.flush()

    def do_POST(self):
        self.connection.settimeout(1)
        index = None
        try:
            request = json.loads(
                self.rfile.read(int(self.headers["Content-Length"]))
            )
            with self.server.lock:
                self.server.requests.append(request)
                index = len(self.server.requests) - 1
            if index >= 2:
                self.server.errors.append("第三次 HTTP 请求：" + repr(request))
                self.send_error(409, "unexpected third generation")
                return
            if index == 1:
                self.server.second_started.set()
            assert request["stream"] is True, request
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Connection", "close")
            self.end_headers()
            self.close_connection = True
            suffix = "-partial" if index == 0 else "-complete"
            self.event({"choices": [{"delta": {
                "content": self.server.prefix + suffix,
            }, "finish_reason": None}]})
            usage = self.server.usage[index]
            self.event({"choices": [], "usage": {
                "prompt_tokens": usage["input"],
                "completion_tokens": usage["output"],
            }})
            if index == 1:
                self.event({"choices": [{"delta": {},
                                         "finish_reason": "stop"}]})
                self.wfile.write(b"data: [DONE]\n\n")
                self.wfile.flush()
                return
            self.server.first_ready.set()
            until = time.monotonic() + 10
            while not self.server.second_started.wait(0.05):
                if time.monotonic() >= until:
                    raise TimeoutError("首请求 10 秒内未被插话取消")
                self.wfile.write(b": keepalive\n\n")
                self.wfile.flush()
        except (BrokenPipeError, ConnectionResetError):
            if not self.server.first_ready.is_set() or index != 0:
                self.server.errors.append("正文及用量发送时连接提前关闭")
        except Exception as error:
            self.server.errors.append(repr(error))
        finally:
            if self.server.first_ready.is_set() and index == 0:
                self.server.first_closed.set()


def configuration(directory, server):
    # 与现有严格 JSONC 夹具保持相同 Provider/Model 字段。
    path = Path(directory) / "interruption-config.json"
    path.write_text(json.dumps({
        "roles": [{"name": role, "system_prompt": "isolated fixture",
                   "tools": []} for role in ("implementer", "reviewer")],
        "resources": {"filesystem_floor_bytes": 1},
        "providers": [{
            "name": "local", "adapter": "openai-chat-completions",
            "endpoint": f"http://127.0.0.1:{server.server_port}/generate",
            "models": [{"name": "demo", "model": "scripted",
                        "context_length": 32768}],
        }],
    }), encoding="utf-8")
    return path


def wait(terminal, server, predicate, label):
    def checked():
        server.check()
        return predicate()
    terminal.wait(checked, label)


def original(content):
    head, separator, body = content.partition("\n")
    if separator and head.startswith("[source session=") and head.endswith("]"):
        assert not body.startswith("[source session="), content
        return body
    return content


def dialogue(messages):
    return [(item["role"], original(item["content"])) for item in messages
            if item["role"] in {"user", "assistant"}
            and not item["content"].startswith((
                "Runtime context (", "<session-history>",
                "<session-history-since>",
            ))]


def messages(state, agent):
    return state["sessions"][str(agent["session"])]["messages"]


def expected(prefix):
    return [("user", prefix + "-original"),
            ("assistant", prefix + "-partial"),
            ("user", prefix + "-interjection"),
            ("assistant", prefix + "-complete")]


def completed(state):
    return (len(state.get("runs", {})) == 1
            and len(state.get("turns", {})) == 1
            and next(iter(state["runs"].values()))["state"] == "Completed"
            and next(iter(state["turns"].values()))["state"]
            == "Completed")


def verify(state, initial, active, agent, server):
    server.check()
    assert state["tasks"] == initial["tasks"] == {}
    assert len(state["agents"]) == 1
    assert state["agents"][str(agent["id"])]["session"] == agent["session"]
    assert completed(state), state
    run, = state["runs"].values()
    turn, = state["turns"].values()
    assert (run["id"], run["task"], run["lease"]) == active
    assert run["agent"] == agent["id"] and run["error"] is None
    assert run["task"] == turn["id"]
    assert turn["attempts"] == [run["id"]]
    assert turn["lease"] == run["lease"]
    assert isinstance(run["lease"], int) and run["lease"] > 0
    assert len(run["requests"]) == len(server.requests) == 2
    # Identity 是进程内的 lease/index；Journal 用原 Run 的请求下标定位。
    for index, record in enumerate(run["requests"]):
        assert record["model"] == "local/demo", record
        assert record["usage"] == server.usage[index], record
    assert run["requests"][0]["failure"] == {"kind": "RequestInterrupted"}
    assert run["requests"][1]["failure"] is None
    assert run["input_tokens"] == sum(u["input"] for u in server.usage)
    assert run["output_tokens"] == sum(u["output"] for u in server.usage)
    history = messages(state, agent)
    assert dialogue(history) == expected(server.prefix), history
    for item in history:
        if item["role"] == "assistant":
            assert item["run"] == run["id"], item
            assert not item["calls"] and item.get("replay") is None, item
    assert not state["tools"], state["tools"]
    inputs = state["interjections"]
    assert len(inputs) == 1, inputs
    assert inputs[0]["text"] == server.prefix + "-interjection"
    assert inputs[0]["run"] == run["id"]
    assert inputs[0]["session"] == agent["session"]
    assert inputs[0]["delivered"] and not inputs[0]["withdrawn"]
    # HTTP 投影允许来源首行；正文顺序与出现次数必须与原历史相同。
    assert dialogue(server.requests[0]["messages"]) == expected(server.prefix)[:1]
    assert dialogue(server.requests[1]["messages"]) == expected(server.prefix)[:3]
    assert all(not message.get("tool_calls")
               for request in server.requests for message in request["messages"])


def first_round(terminal, server):
    terminal.ready()
    initial = snapshot(terminal.journal)
    assert len(initial["agents"]) == 1
    agent, = initial["agents"].values()
    assert request_counts(initial) == (0, 0), initial
    terminal.input(default=True)
    terminal.command(server.prefix + "-original")
    wait(terminal, server, lambda: server.first_ready.is_set(), "首 SSE 已 flush")
    wait(terminal, server,
         lambda: server.prefix + "-partial" in terminal.visible(),
         "生成中真实屏幕出现 partial")
    started = snapshot(terminal.journal)
    run, = started["runs"].values()
    assert run["state"] == "Generating", run
    assert len(run["requests"]) == 1 and len(server.requests) == 1
    active = run["id"], run["task"], run["lease"]
    terminal.send("\x17i")
    terminal.command(server.prefix + "-interjection")
    wait(terminal, server,
         lambda: completed(snapshot(terminal.journal)),
         "同 Run 与 ConversationTurn 持久完成")
    wait(terminal, server, lambda: server.first_closed.is_set(), "首 SSE 收尾")
    wait(terminal, server,
         lambda: server.prefix + "-complete" in terminal.visible(),
         "真实屏幕出现 complete")
    saved = snapshot(terminal.journal)
    verify(saved, initial, active, agent, server)
    print("生成完成画面：\n" + terminal.visible(), flush=True)
    terminal.finish()
    verify(snapshot(terminal.journal), initial, active, agent, server)
    return saved, initial, active, agent


def restored_round(terminal, server, saved, initial, active, agent):
    terminal.ready()
    terminal.input(default=True)
    wait(terminal, server,
         lambda: all(server.prefix + suffix in terminal.visible()
                     for suffix in ("-partial", "-complete")),
         "恢复 Conversation 实际屏幕显示两段正文")
    print("恢复画面：\n" + terminal.visible(), flush=True)
    print("等待：恢复后连续 500ms 零新增 HTTP", flush=True)
    until = time.monotonic() + 0.5
    while time.monotonic() < until:
        assert time.monotonic() < terminal.deadline, "整轮 120 秒超时"
        terminal.pump()
        assert terminal.process.poll() is None, "恢复进程提前退出"
        current = snapshot(terminal.journal)
        assert request_counts(current) == request_counts(saved) == (1, 2)
        assert messages(current, agent) == messages(saved, agent)
        assert current["runs"] == saved["runs"], current["runs"]
        assert current["turns"] == saved["turns"], current["turns"]
        verify(current, initial, active, agent, server)
    terminal.finish()
    verify(snapshot(terminal.journal), initial, active, agent, server)


def timed_out(_signum, _frame):
    raise TimeoutError("整轮超过 120 秒")


def run():
    deadline = time.monotonic() + 120
    previous = signal.signal(signal.SIGALRM, timed_out)
    signal.setitimer(signal.ITIMER_REAL, 120)
    server = None
    worker = None
    try:
        with tempfile.TemporaryDirectory(prefix="magumu-interruption-") as directory:
            server = ModelServer("interrupt-" + secrets.token_hex(4))
            worker = threading.Thread(target=server.serve_forever, daemon=True)
            worker.start()
            config = configuration(directory, server)
            saved = None
            for restoring in (False, True):
                terminal = Terminal(directory, config, deadline)
                succeeded = False
                try:
                    if restoring:
                        restored_round(terminal, server, *saved)
                    else:
                        saved = first_round(terminal, server)
                    succeeded = True
                finally:
                    try:
                        if not succeeded:
                            terminal.failure()
                            print("SSE 失败详情：", server.errors, flush=True)
                            print("HTTP 请求：", server.requests, flush=True)
                            print("Journal：", snapshot(terminal.journal), flush=True)
                    finally:
                        terminal.cleanup()
            server.check()
    finally:
        if server is not None:
            server.second_started.set()
            server.shutdown()
            server.server_close()
        if worker is not None:
            worker.join(timeout=3)
        signal.setitimer(signal.ITIMER_REAL, 0)
        signal.signal(signal.SIGALRM, previous)
    print("PTY PASS：同 Run 插话、partial、精确用量、恢复零 HTTP、终端还原")


if __name__ == "__main__":
    run()
