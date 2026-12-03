"""2026语义PTY夹具：仅回环HTTP、白名单环境、物理终端与可控远端等待"""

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
import termios
import threading
import time

import pyte
from wcwidth import wcwidth

FACT = "Alpha retained system fact"
QUERY = "unmatchedsemanticneedle2026"
GIT_NEEDLE = "PTY_GIT_ARCHIVE_2026"
GIT_BODY = "PTY_GIT_EXACT_BODY_2026: archive is not a Memory"
NOTE = "PTY_EXTERNAL_NOTE_2026"
FAKE_KEY = "isolated-loopback-semantic-fixture-key"


def environment(root):
    """不继承用户凭据、配置选择器、代理、Git全局配置或真实HOME。"""
    return {
        "PATH": os.environ.get("PATH", os.defpath),
        "HOME": str(root / "home"),
        "XDG_CONFIG_HOME": str(root / "config"),
        "XDG_STATE_HOME": str(root / "state"),
        "XDG_CACHE_HOME": str(root / "cache"),
        "XDG_DATA_HOME": str(root / "data"),
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_CONFIG_GLOBAL": os.devnull,
        "GIT_TERMINAL_PROMPT": "0",
        "MAGUMU_SEMANTIC_FIXTURE_KEY": FAKE_KEY,
        "TERM": "xterm-256color",
        "COLORTERM": "truecolor",
        "LANG": "C.UTF-8",
    }


class Terminal:
    """输入只通过PTY主端；断言以VT重绘后的屏幕为准。"""

    def __init__(self, root, project, binary, config):
        """写入临时配置，以白名单环境启动真实宿主并保存termios。"""
        self.root = root
        self.master, self.slave = pty.openpty()
        self.original = termios.tcgetattr(self.slave)
        fcntl.ioctl(
            self.slave, termios.TIOCSWINSZ, struct.pack("HHHH", 60, 160, 0, 0)
        )
        self.screen = pyte.Screen(160, 60)
        self.stream = pyte.ByteStream(self.screen)
        self.journal = root / "journal.jsonl"
        path = root / "config.json"
        path.write_text(json.dumps(config), encoding="utf-8")

        def child():
            os.setsid()
            fcntl.ioctl(0, termios.TIOCSCTTY, 0)

        self.process = subprocess.Popen(
            [
                str(binary),
                "--config",
                str(path),
                "--workspace",
                str(project),
                "--journal",
                str(self.journal),
                "--trust-project",
                "--no-log",
            ],
            stdin=self.slave,
            stdout=self.slave,
            stderr=self.slave,
            cwd=project,
            env=environment(root),
            preexec_fn=child,
        )

    def visible(self):
        """读取当前VT格并处理宽字占位，不从历史字节猜测屏幕状态。"""
        # 增量重绘可暂留孤立的宽字占位；pyte.display会对空串取[0]。
        # 保留真实VT格内容，仅把失去前导宽字的占位显示为空格。
        lines = []
        for y in range(self.screen.lines):
            line = []
            wide = False
            for x in range(self.screen.columns):
                if wide:
                    wide = False
                    continue
                char = self.screen.buffer[y][x].data or " "
                assert sum(map(wcwidth, char[1:])) == 0, char
                wide = wcwidth(char[0]) == 2
                line.append(char)
            lines.append("".join(line))
        return "\n".join(lines)

    def pump(self, timeout=0.005):
        """有界读取PTY；存活宿主的读取失败必须作为夹具错误暴露。"""
        if select.select([self.master], [], [], timeout)[0]:
            try:
                self.stream.feed(os.read(self.master, 65536))
            except OSError as error:
                if self.process.poll() is None:
                    raise AssertionError("PTY读取失败") from error

    def until(self, predicate, label, timeout=20):
        """持续收屏直到观测成立，超时或提前退出携带当前画面失败。"""
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            self.pump()
            if predicate():
                return
            assert self.process.poll() is None, (
                label,
                self.process.returncode,
                self.visible(),
            )
        raise AssertionError((label, self.visible()))

    def send(self, text):
        """经PTY发送完整UTF-8字节，短写也视为输入失败。"""
        data = text.encode("utf-8")
        assert os.write(self.master, data) == len(data)

    def submit(self, text):
        """括号粘贴后提交，避免命令候选首个Enter只接受词。"""
        self.send("\x1b[200~" + text + "\x1b[201~\r")

    def wait_text(self, text):
        """等待当前VT画面包含文本，不匹配已经滚走的历史输出。"""
        self.until(lambda: text in self.visible(), text)

    def completed(self, count):
        """屏幕回复出现后仍等Journal真实完成，避免新任务抢先提交。"""

        def ready():
            snapshot = self.snapshot()
            if snapshot is None:
                return False
            runs = list(snapshot.get("runs", {}).values())
            assert all(
                run["state"] not in ("Failed", "Cancelled") for run in runs
            ), snapshot
            return len(runs) == count and all(
                run["state"] == "Completed" for run in runs
            )

        self.until(ready, f"{count}个真实Run完成")

    def snapshot(self):
        """只读最后完整Journal记录，不改动生产会话或持久知识。"""
        if not self.journal.exists():
            return None
        for line in reversed(self.journal.read_bytes().splitlines()):
            try:
                return json.loads(line)
            except json.JSONDecodeError:
                continue
        return None

    def close(self):
        """正常退出并排空PTY，验证零退出码及终端属性恢复。"""
        self.send("\x04")
        deadline = time.monotonic() + 10
        while self.process.poll() is None and time.monotonic() < deadline:
            self.pump()
        assert self.process.poll() == 0, self.visible()
        assert termios.tcgetattr(self.slave) == self.original

    def dispose(self):
        """异常路径杀整个宿主进程组并关闭PTY；调用方放在finally中执行。"""
        if self.process.poll() is None:
            os.killpg(self.process.pid, signal.SIGKILL)
            self.process.wait()
        os.close(self.master)
        os.close(self.slave)


def tool_result(request):
    """只解析最新实际tool消息，不把提示词中出现的命中当检索成功。"""
    message = next(
        message
        for message in reversed(request["messages"])
        if message["role"] == "tool"
    )
    content = message["content"]
    assert content.startswith("[source session="), content
    result = json.loads(content.split("\n", 1)[1])
    assert "error" not in result, result
    return result.get("result", result)


def wire_name(name):
    """对应orchestration/src/model.rs的UTF-8十六进制传输名。"""
    return "t_" + name.encode("utf-8").hex()


def validate_tool_history(request, expected):
    """后续真实HTTP必须保留编码名、参数和tool_call_id关联。"""
    calls = [
        call
        for message in request["messages"]
        if message["role"] == "assistant"
        for call in message.get("tool_calls", [])
    ]
    results = [
        message for message in request["messages"] if message["role"] == "tool"
    ]
    assert len(calls) == len(results) == len(expected), (
        calls,
        results,
        expected,
    )
    for actual, result, issued in zip(calls, results, expected):
        assert actual["id"] == result["tool_call_id"] == issued["id"]
        assert actual["type"] == issued["type"] == "function"
        assert actual["function"]["name"] == issued["function"]["name"]
        assert json.loads(actual["function"]["arguments"]) == json.loads(
            issued["function"]["arguments"]
        ), actual


def call(request, name, arguments, index):
    """验证工具在本次实际请求中可见，再生成可关联的唯一tool_call_id。"""
    name = wire_name(name)
    names = [tool["function"]["name"] for tool in request["tools"]]
    assert name in names, (name, names)
    return {
        "tool_calls": [
            {
                "index": 0,
                "id": f"semantic-pty-{index}",
                "type": "function",
                "function": {"name": name, "arguments": json.dumps(arguments)},
            }
        ]
    }


class Loopback:
    """每个请求记录路径；语义端点等待测试线程释放，期间真实TUI持续收键。"""

    def __init__(self):
        """只监听本地随机端口；保存请求与错误供测试线程同步核对。"""
        self.requests = []
        self.failure: str | None = None
        self.gates = []
        self.ready = threading.Event()
        self.chats = {"frontend-semantic": 0, "frontend-condition": 0}
        self.calls = {model: [] for model in self.chats}
        self.git_oid = None
        self.note_id = None
        fixture = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, format, *args):
                pass

            def do_POST(self):
                try:
                    request = json.loads(
                        self.rfile.read(int(self.headers["Content-Length"]))
                    )
                    assert self.headers.get("Authorization") == (
                        "Bearer " + FAKE_KEY
                    )
                    fixture.requests.append((self.path, request))
                    assert len(fixture.requests) <= 100, "小规模请求上限"
                    content_type, body = fixture.reply(self.path, request)
                    self.send_response(200)
                    self.send_header("Content-Type", content_type)
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                    self.wfile.flush()
                except Exception as error:
                    fixture.failure = repr(error)
                    self.close_connection = True

            def do_HEAD(self):
                try:
                    assert self.path == "/condition-ready", self.path
                    assert self.headers.get("Authorization") is None
                    assert self.headers.get("Cookie") is None
                    status = 204 if fixture.ready.is_set() else 503
                    fixture.requests.append((self.path, {"status": status}))
                    self.send_response(status)
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                except Exception as error:
                    fixture.failure = repr(error)
                    self.close_connection = True

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        self.thread = threading.Thread(
            target=self.server.serve_forever,
            daemon=True,
        )
        self.thread.start()
        self.origin = f"http://127.0.0.1:{self.server.server_port}"

    def check(self):
        """把HTTP线程的错误显式传回测试线程，避免后台异常被静默丢失。"""
        assert self.failure is None, self.failure

    def reply(self, path, request):
        """按端点提供受控结果，语义请求必须等输入采样线程释放gate。"""
        if path in ("/embeddings", "/rerank"):
            assert "messages" not in request, request
            gate = threading.Event()
            self.gates.append((path, gate))
            assert gate.wait(15), "物理PTY采样未释放语义HTTP"
            if path == "/embeddings":
                assert request["model"] == "embedding-local"
                assert request["input"] in (FACT, QUERY), request
                assert request["dimensions"] == 2
                assert request["encoding_format"] == "float"
                body = {
                    "model": "embedding-local",
                    "data": [{"index": 0, "embedding": [1.0, 0.1]}],
                    "usage": {"prompt_tokens": 4},
                }
            else:
                assert request["model"] == "rerank-local"
                assert request["query"] == QUERY
                assert request["documents"] == [FACT], request
                body = {
                    "results": [{"index": 0}],
                    "usage": {"total_tokens": 5},
                }
            return "application/json", json.dumps(body).encode()
        assert path == "/chat", path
        model = request["model"]
        if model == "maintenance":
            assert not request.get("tools"), request
            payload = json.loads(request["messages"][-1]["content"])
            assert payload["kind"] in (
                "Verify",
                "Deduplicate",
                "ExtractPrimer",
                "Historian",
            ), payload
            result = (
                {"summaries": ["本地测试闭合前缀摘要"]}
                if payload["kind"] == "Historian"
                else {"actions": []}
            )
            delta = {"content": json.dumps(result, ensure_ascii=False)}
        else:
            # /agent创建独立会话；writer的调用不能混入reader的HTTP历史。
            if model == "frontend-semantic" and self.chats[model] == 2:
                writer_calls = {call["id"] for call in self.calls[model]}
                self.calls[model] = []
                # 共享项目事实可由实时知识层注入；writer的原始调用及用户历史隔离。
                for message in request["messages"]:
                    assert message.get("tool_call_id") not in writer_calls, (
                        "reader收到writer工具结果"
                    )
                    assert all(
                        call["id"] not in writer_calls
                        for call in message.get("tool_calls", [])
                    ), "reader收到writer工具调用"
                    if message["role"] == "user":
                        original = "record a shared project fact and finish"
                        assert original not in message["content"], (
                            "reader收到writer原始用户正文",
                            [
                                line for value in request["messages"]
                                for line in
                                value.get("content", "").splitlines()
                                if line.startswith("Agent ")
                                or "Current Run ID:" in line
                            ],
                        )
            validate_tool_history(request, self.calls[model])
            index = self.chats[model]
            self.chats[model] += 1
            delta = (
                self.semantic_chat(request, index)
                if model == "frontend-semantic"
                else self.condition_chat(request, index)
            )
            self.calls[model].extend(delta.get("tool_calls", []))
        reason = "tool_calls" if "tool_calls" in delta else "stop"
        frame = {
            "choices": [{"delta": delta, "finish_reason": reason}],
            "usage": {"prompt_tokens": 90, "completion_tokens": 10},
        }
        body = (
            "data: "
            + json.dumps(frame, ensure_ascii=False)
            + "\n\ndata: [DONE]\n\n"
        ).encode()
        return "text/event-stream", body

    def semantic_chat(self, request, index):
        """固定前台调用序列：写事实、语义检索、Git检索与精确原文展开。"""
        if index == 0:
            return call(
                request,
                "ctx_memory",
                {
                    "action": "write",
                    "content": FACT,
                },
                index,
            )
        if index == 1:
            assert tool_result(request)["entry"]["content"] == FACT
            return {"content": "PTY_FACT_WRITTEN_OK"}
        if index == 2:
            return call(
                request,
                "ctx_search",
                {
                    "query": QUERY,
                    "sources": ["memory"],
                },
                index,
            )
        if index == 3:
            page = tool_result(request)
            assert len(page["entries"]) == 1, page
            assert page["entries"][0]["content"] == FACT, page
            assert QUERY not in FACT, "必须没有字面命中"
            return {"content": "PTY_SEMANTIC_RESULT_OK"}
        if index == 4:
            return call(
                request,
                "ctx_search",
                {
                    "query": GIT_NEEDLE,
                    "sources": ["git_commit"],
                },
                index,
            )
        if index == 5:
            page = tool_result(request)
            assert not page["entries"], page
            assert len(page["hits"]) == 1, page
            hit = page["hits"][0]
            assert hit["kind"] == "git_commit", hit
            assert hit["source"]["message"] == self.git_oid, hit
            assert hit["source"]["session"] == "git_commit"
            assert len(hit["source"]["digest"]) == 64
            assert GIT_NEEDLE in hit["preview"]
            return call(
                request,
                "ctx_expand",
                {
                    "source": hit["source"],
                    "part": "content",
                    "offset": 0,
                    "limit": 8192,
                },
                index,
            )
        assert index == 6, "意外重放前台聊天"
        page = tool_result(request)
        assert GIT_NEEDLE in page["text"] and GIT_BODY in page["text"]
        assert page["source"]["message"] == self.git_oid
        assert page["next_offset"] is None, page
        return {"content": "PTY_GIT_EXPANDED_OK"}

    def condition_chat(self, request, index):
        """验证显式checker从Pending到Ready，拒绝意外前台重放。"""
        if index == 0:
            return call(
                request,
                "ctx_note",
                {
                    "action": "write",
                    "content": NOTE,
                    "condition": {
                        "checker": "http_status",
                        "arguments": {
                            "url": self.origin + "/condition-ready",
                            "status": "204",
                        },
                    },
                },
                index,
            )
        if index == 1:
            entry = tool_result(request)["entry"]
            assert entry["state"] == "Pending", entry
            self.note_id = entry["id"]
            return {"content": "PTY_NOTE_PENDING_OK"}
        if index == 2:
            return call(
                request,
                "ctx_note",
                {
                    "action": "read",
                    "state": "ready",
                },
                index,
            )
        assert index == 3, "意外重放条件前台聊天"
        entries = tool_result(request)["entries"]
        assert len(entries) == 1, entries
        assert entries[0]["id"] == self.note_id
        assert entries[0]["content"] == NOTE
        assert entries[0]["state"] == "Ready"
        return {"content": "PTY_REGISTERED_CHECKER_READY_OK"}

    def close(self):
        """先释放HTTP等待门，再停止服务器并有界join线程，避免回收死锁。"""
        for _, gate in self.gates:
            gate.set()
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=5)
