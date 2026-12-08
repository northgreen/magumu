#!/usr/bin/env python3
"""3.3：固定安装产物、回环 SSE、真实 PTY 与私有 Journal 验收。"""

from contextlib import contextmanager
import errno
import fcntl
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import pty
import select
import signal
import struct
import subprocess
import tempfile
import termios
import threading
import time

import pyte


SUMMARY = "TURN_TASK_COMPLETION_VERIFIED"
REPLY = "TURN_TASK_NATURAL_REPLY"
REMINDER = "尚未提交执行完成协议"


def tool_name(request):
    """兼容适配器的精确名与 HTTP 安全编码名。"""
    names = {"task_complete", "t_" + "task_complete".encode().hex()}
    return [
        tool["function"]["name"]
        for tool in request.get("tools", [])
        if tool["function"]["name"] in names
    ]


@contextmanager
def scripted_model(mode):
    """沿用 model_fixture 的受管回环 SSE 模式，记录实际 HTTP。"""
    requests, errors = [], []
    release = threading.Event()

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_args):
            pass

        def do_POST(self):
            try:
                self.respond()
            except Exception as error:
                errors.append(repr(error))

        def respond(self):
            length = int(self.headers["Content-Length"])
            request = json.loads(self.rfile.read(length))
            requests.append(request)
            index = len(requests)
            if mode == "complete" and index == 2:
                assert release.wait(8), "completion response gate timed out"
                names = tool_name(request)
                assert len(names) == 1, request.get("tools")
                delta = {
                    "tool_calls": [
                        {
                            "index": 0,
                            "id": "explicit-completion",
                            "type": "function",
                            "function": {
                                "name": names[0],
                                "arguments": json.dumps({"summary": SUMMARY}),
                            },
                        }
                    ]
                }
                finish = "tool_calls"
            else:
                delta, finish = {"content": REPLY}, "stop"
            event = {"choices": [{"delta": delta, "finish_reason": finish}]}
            frame = "data: " + json.dumps(event)
            body = (frame + "\n\ndata: [DONE]\n\n").encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            self.wfile.flush()

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    worker = threading.Thread(target=server.serve_forever, daemon=True)
    worker.start()
    try:
        yield server.server_port, requests, errors, release
    finally:
        release.set()
        server.shutdown()
        server.server_close()
        worker.join(timeout=3)
        assert not worker.is_alive(), "HTTP server thread leaked"


def isolated_environment(root):
    """隔离配置、状态、Pi 来源及代理；密钥沿用夹具的无凭据模式。"""
    environment = {
        "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
        "TERM": "xterm-256color",
        "LANG": "C.UTF-8",
        "HOME": str(root / "home"),
        "XDG_CONFIG_HOME": str(root / "config"),
        "XDG_STATE_HOME": str(root / "state"),
        "XDG_CACHE_HOME": str(root / "cache"),
        "PI_CODING_AGENT_DIR": str(root / "pi"),
        "NO_PROXY": "127.0.0.1,localhost",
    }
    if "LD_LIBRARY_PATH" in os.environ:
        environment["LD_LIBRARY_PATH"] = os.environ["LD_LIBRARY_PATH"]
    for name in (
        "HOME",
        "XDG_CONFIG_HOME",
        "XDG_STATE_HOME",
        "XDG_CACHE_HOME",
        "PI_CODING_AGENT_DIR",
    ):
        Path(environment[name]).mkdir(parents=True)
    return environment


def configuration(root, port):
    """默认发现 config.jsonc，同时实际使用注释和尾随逗号。"""
    value = {
        "default_role": "worker",
        "roles": [
            {
                "name": "worker",
                "system_prompt": "isolated fixture",
                "tools": [],
                "permissions": [],
            }
        ],
        "providers": [
            {
                "name": "local",
                "adapter": "openai-chat-completions",
                "endpoint": f"http://127.0.0.1:{port}/generate",
                "models": [
                    {"name": "test", "model": "scripted",
                     "context_length": 131072}
                ],
            }
        ],
    }
    path = root / "config/magumu/config.jsonc"
    path.parent.mkdir(parents=True)
    text = json.dumps(value, ensure_ascii=False, indent=2)
    path.write_text(
        "// isolated 2026 PTY fixture\n" + text[:-2] + ",\n}\n",
        encoding="utf-8",
    )
    return path


def cli(binary, root, environment, *arguments):
    result = subprocess.run(
        [str(binary), *arguments],
        cwd=root,
        env=environment,
        capture_output=True,
        text=True,
        timeout=8,
    )
    assert result.returncode == 0, (arguments, result.stdout, result.stderr)
    return result.stdout


def role_permissions_schema(schema):
    """沿 roles.items 的引用解析角色声明，避免匹配其他 permissions。"""

    def resolve(node):
        while "$ref" in node:
            reference = node["$ref"]
            assert reference.startswith("#/"), reference
            node = schema
            for part in reference[2:].split("/"):
                node = node[part.replace("~1", "/").replace("~0", "~")]
        return node

    roles = resolve(schema["properties"]["roles"])
    role = resolve(roles["items"])
    assert "permissions" in role["properties"], role


class Terminal:
    """私有 Journal 可在宿主活跃期间只读；VT 和状态共同提供证据。"""

    def __init__(self, binary, root, environment):
        self.journal = root / "journal.jsonl"
        self.master, self.slave = pty.openpty()
        self.process = None
        self.output = bytearray()
        self.screen = pyte.Screen(140, 45)
        self.stream = pyte.ByteStream(self.screen)
        self.original = termios.tcgetattr(self.slave)
        try:
            fcntl.ioctl(
                self.slave, termios.TIOCSWINSZ,
                struct.pack("HHHH", 45, 140, 0, 0)
            )
            self.process = subprocess.Popen(
                [
                    str(binary),
                    "--workspace",
                    str(root),
                    "--journal",
                    str(self.journal),
                    "--no-log",
                ],
                cwd=root,
                env=environment,
                stdin=self.slave,
                stdout=self.slave,
                stderr=self.slave,
                preexec_fn=self.child_setup,
            )
        except BaseException:
            self.close()
            raise

    @staticmethod
    def child_setup():
        os.setsid()
        fcntl.ioctl(0, termios.TIOCSCTTY, 0)

    def snapshot(self):
        if not self.journal.exists():
            return {}
        data = self.journal.read_bytes()
        # 仅忽略尚未写完的尾行；完整损坏记录直接报错。
        lines = data.splitlines()
        if data and not data.endswith(b"\n"):
            lines = lines[:-1]
        return json.loads(lines[-1]) if lines else {}

    def visible(self):
        return "\n".join(
            "".join(self.screen.buffer[y][x].data
                    for x in range(self.screen.columns))
            for y in range(self.screen.lines)
        )

    def pump(self):
        if not select.select([self.master], [], [], 0.03)[0]:
            return
        try:
            chunk = os.read(self.master, 65536)
        except OSError as error:
            if error.errno != errno.EIO:
                raise
            return
        self.output.extend(chunk)
        self.stream.feed(chunk)

    def until(self, predicate, label):
        deadline = time.monotonic() + 8
        while time.monotonic() < deadline:
            self.pump()
            if predicate():
                return
            assert self.process.poll() is None, (label, self.output[-2000:])
        raise AssertionError((label, self.visible(), self.snapshot()))

    def send(self, text):
        os.write(self.master, text.encode())

    def idle(self):
        agents = self.snapshot().get("agents", {})
        return bool(agents) and all(
            agent["current"] is None for agent in agents.values()
        )

    def settled(self, requests, count):
        self.until(self.idle, "execution released agent")
        deadline = time.monotonic() + 0.4
        while time.monotonic() < deadline:
            self.pump()
            assert self.process.poll() is None, self.output[-2000:]
            assert len(requests) == count, requests

    def shutdown(self):
        self.send("\x04")
        self.until(lambda: self.process.poll() is not None, "clean shutdown")
        self.pump()
        assert self.process.returncode == 0, self.output[-2000:]
        assert termios.tcgetattr(self.slave) == self.original
        assert b"\x1b[?1049l" in self.output

    def close(self):
        if self.process is not None and self.process.poll() is None:
            os.killpg(self.process.pid, signal.SIGKILL)
            self.process.wait(timeout=8)
        os.close(self.master)
        os.close(self.slave)


def ordinary(terminal, requests, release):
    terminal.send("ordinary conversation probe\r")
    terminal.until(
        lambda: len(requests) == 1 and terminal.idle()
        and REPLY in terminal.visible(),
        "ordinary reply settled",
    )
    terminal.settled(requests, 1)
    state = terminal.snapshot()
    assert not state.get("tasks"), state.get("tasks")
    assert len(state["turns"]) == 1, state.get("turns")
    turn = next(iter(state["turns"].values()))
    assert turn["state"] == "Completed", turn
    assert not tool_name(requests[0]), requests[0].get("tools")


def task(terminal):
    tasks = terminal.snapshot().get("tasks", {})
    assert len(tasks) == 1, tasks
    return next(iter(tasks.values()))


def explicit(terminal, requests, release):
    terminal.send("/task --max-model-requests 3 -- explicit task probe\r")
    terminal.until(lambda: len(requests) == 2, "natural reply continued")
    assert len(tool_name(requests[0])) == 1, requests[0].get("tools")
    assert any(
        message["role"] == "user" and REMINDER in message.get("content", "")
        for message in requests[1]["messages"]
    ), requests[1]
    assert any(message["role"] == "assistant"
               and REPLY in message.get("content", "")
               for message in requests[1]["messages"]), requests[1]
    before = task(terminal)
    assert before["completion"] is None, before
    assert before["state"] != "AwaitingReview", before
    release.set()
    terminal.until(
        lambda: task(terminal)["state"] == "AwaitingReview" and terminal.idle(),
        "completion awaiting trusted review",
    )
    terminal.settled(requests, 2)
    completed = task(terminal)
    assert completed["budget"]["max_model_requests"] == 3, completed
    assert completed["usage"]["model_requests"] == 2, completed
    assert completed["usage"]["tool_calls"] == 1, completed
    assert completed["completion"]["summary"] == SUMMARY, completed
    assert completed["completion"]["lease"] == completed["lease"], completed
    assert completed["completion"]["run"] == completed["attempts"][-1]
    terminal.send("\x1b2")
    terminal.until(
        lambda: any(
            "AwaitingReview" in row and f"v{completed['revision']}" in row
            for row in terminal.visible().splitlines()
        ),
        "review revision visible",
    )
    terminal.send(f"/accept {completed['id']}\r")
    terminal.until(
        lambda: task(terminal)["state"] == "Completed",
        "independent trusted acceptance"
    )
    assert task(terminal)["completion"] == completed["completion"]
    assert task(terminal)["usage"] == completed["usage"]
    terminal.settled(requests, 2)


def budget(terminal, requests, release):
    terminal.send("/task --max-model-requests 1 -- budget task probe\r")
    terminal.until(
        lambda: (
            len(requests) == 1
            and terminal.idle()
            and task(terminal)["state"] == "Failed"
        ),
        "budget exhausted after natural reply",
    )
    terminal.settled(requests, 1)
    failed = task(terminal)
    assert failed["error"] == {
        "kind": "TaskBudgetExceeded",
        "detail": "ModelRequests",
    }, failed
    assert failed["usage"]["model_requests"] == 1, failed
    assert failed["budget"]["max_model_requests"] == 1, failed
    assert failed["completion"] is None, failed
    assert len(tool_name(requests[0])) == 1, requests[0].get("tools")


def main():
    binary = Path(os.environ["MAGUMU_BIN"])
    assert binary.is_absolute() and binary.is_file(), binary
    for mode, verify in (
        ("ordinary", ordinary),
        ("complete", explicit),
        ("budget", budget),
    ):
        print(f"PTY WAIT: {mode}", flush=True)
        with tempfile.TemporaryDirectory(prefix="magumu-turn-task-") as name:
            root = Path(name)
            environment = isolated_environment(root)
            with scripted_model(mode) as (port, requests, errors, release):
                path = configuration(root, port)
                cli(binary, root, environment, "config", "check",
                    "--config", str(path))
                exported = cli(binary, root, environment, "config", "schema")
                schema = json.loads(exported)
                role_permissions_schema(schema)
                assert not requests, "configuration CLI issued model HTTP"
                terminal = Terminal(binary, root, environment)
                try:
                    terminal.until(
                        lambda: "MAGUMU" in terminal.visible(),
                        "default JSONC startup"
                    )
                    verify(terminal, requests, release)
                    count = len(requests)
                    terminal.shutdown()
                    assert len(requests) == count, requests
                    assert not errors, errors
                    print(f"PTY PASS: {mode}, HTTP={count}", flush=True)
                finally:
                    release.set()
                    terminal.close()


if __name__ == "__main__":
    main()
