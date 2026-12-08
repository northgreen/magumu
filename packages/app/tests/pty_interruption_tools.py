#!/usr/bin/env python3
"""2026 工具批次期间真实 PTY 插话、原序配对及恢复。"""

import json
from pathlib import Path
import secrets
import signal
import sys
import tempfile
import threading
import time

from pty_collaboration import Terminal, request_counts, snapshot
from pty_interruption import (
    Handler,
    ModelServer,
    completed,
    configuration,
    dialogue,
    expected,
    messages,
    original,
    timed_out,
    wait,
)


def call_ids(server):
    return [server.prefix + suffix for suffix in ("-one", "-two")]


def paired(items, server, http=False):
    key = "tool_call_id" if http else "call_id"
    results = [item for item in items if item["role"] == "tool"]
    assert [item[key] for item in results] == call_ids(server), results
    for item, suffix in zip(results, ("-tool-one", "-tool-two")):
        output = json.loads(original(item["content"]))
        assert output["ok"] is True, output
        assert output["result"]["stdout"] == server.prefix + suffix + "\n", output
    batches = [item for item in items if item.get("tool_calls" if http else "calls")]
    assert len(batches) == 1, batches
    calls = batches[0]["tool_calls" if http else "calls"]
    assert [call["id"] for call in calls] == call_ids(server), calls
    positions = [items.index(item) for item in results]
    assert items.index(batches[0]) < positions[0] < positions[1]
    (interjection,) = [
        i
        for i, item in enumerate(items)
        if item["role"] == "user"
        and original(item["content"]) == server.prefix + "-interjection"
    ]
    assert positions[1] < interjection, items


def tool_arguments(server):
    # 只访问真实工作区根中的临时文件，六秒上限防止遗留子进程。
    first = (
        "from pathlib import Path; import time\n"
        f"Path({server.entered.name!r}).write_text('entered')\n"
        "until = time.monotonic() + 6\n"
        f"while not Path({server.release.name!r}).exists():\n"
        "    if time.monotonic() >= until: raise TimeoutError('release flag')\n"
        "    time.sleep(0.01)\n"
        f"print({(server.prefix + '-tool-one')!r})\n"
    )
    second = (
        "from pathlib import Path\n"
        f"print({(server.prefix + '-tool-two')!r})\n"
        f"Path({server.second_done.name!r}).write_text('done')\n"
    )
    return [
        {"program": str(Path(sys.executable).resolve()), "args": ["-c", script]}
        for script in (first, second)
    ]


class ToolHandler(Handler):
    def do_POST(self):
        try:
            self.connection.settimeout(1)
            request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            with self.server.lock:
                self.server.requests.append(request)
                index = len(self.server.requests) - 1
            if index >= 2:
                raise AssertionError("第三次 HTTP 请求：" + repr(request))
            assert request["stream"] is True, request
            if index == 1:
                self.server.timeline["second_http"] = time.monotonic()
                paired(request["messages"], self.server, http=True)
                assert dialogue(request["messages"]) == expected(self.server.prefix)[:3]
                state = snapshot(self.server.journal)
                assert len(state["tools"]) == 2, state["tools"]
                assert all(tool["state"] == "completed" for tool in state["tools"]), (
                    state["tools"]
                )
                assert self.server.second_done.exists()
                self.server.second_started.set()
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Connection", "close")
            self.end_headers()
            self.close_connection = True
            suffix = "-partial" if index == 0 else "-complete"
            self.event(
                {
                    "choices": [
                        {
                            "delta": {
                                "content": self.server.prefix + suffix,
                            },
                            "finish_reason": None,
                        }
                    ]
                }
            )
            usage = self.server.usage[index]
            self.event(
                {
                    "choices": [],
                    "usage": {
                        "prompt_tokens": usage["input"],
                        "completion_tokens": usage["output"],
                    },
                }
            )
            if index == 0:
                self.send_calls(request)
            self.event(
                {
                    "choices": [
                        {
                            "delta": {},
                            "finish_reason": "tool_calls" if index == 0 else "stop",
                        }
                    ]
                }
            )
            self.wfile.write(b"data: [DONE]\n\n")
            self.wfile.flush()
        except Exception as error:
            self.server.errors.append(repr(error))
            self.close_connection = True

    def send_calls(self, request):
        names = {tool["function"]["name"] for tool in request["tools"]}
        name = next(
            (
                candidate
                for candidate in ("process.exec", "t_" + "process.exec".encode().hex())
                if candidate in names
            ),
            None,
        )
        assert name is not None, names
        for index, (identifier, arguments) in enumerate(
            zip(call_ids(self.server), tool_arguments(self.server))
        ):
            self.event(
                {
                    "choices": [
                        {
                            "delta": {
                                "tool_calls": [
                                    {
                                        "index": index,
                                        "id": identifier,
                                        "type": "function",
                                        "function": {
                                            "name": name,
                                            "arguments": json.dumps(arguments),
                                        },
                                    }
                                ]
                            },
                            "finish_reason": None,
                        }
                    ]
                }
            )


def verify(state, active, agent, server):
    server.check()
    assert completed(state) and state["tasks"] == {}, state
    assert len(state["agents"]) == 1
    assert state["agents"][str(agent["id"])]["session"] == agent["session"]
    (run,) = state["runs"].values()
    (turn,) = state["turns"].values()
    assert (run["id"], run["task"], run["lease"]) == active
    assert run["agent"] == agent["id"] and run["error"] is None
    assert run["task"] == turn["id"] and turn["attempts"] == [run["id"]]
    assert turn["lease"] == run["lease"] > 0
    assert len(run["requests"]) == len(server.requests) == 2
    for record, usage in zip(run["requests"], server.usage):
        assert record["model"] == "local/demo" and record["failure"] is None
        assert record["usage"] == usage, record
    assert run["input_tokens"] == sum(u["input"] for u in server.usage)
    assert run["output_tokens"] == sum(u["output"] for u in server.usage)
    history = messages(state, agent)
    assert dialogue(history) == expected(server.prefix), history
    paired(history, server)
    assert all(
        item["run"] == run["id"]
        for item in history
        if item["role"] in {"assistant", "tool"}
    )
    assert len(state["tools"]) == 2, state["tools"]
    tools = {tool["id"]: tool for tool in state["tools"]}
    assert set(tools) == set(call_ids(server))
    for identifier, suffix, arguments in zip(
        call_ids(server), ("-tool-one", "-tool-two"), tool_arguments(server)
    ):
        tool = tools[identifier]
        assert tool["run"] == run["id"] and tool["agent"] == agent["id"]
        assert tool["name"] == "process.exec" and tool["arguments"] == arguments
        assert tool["state"] == "completed" and tool["error"] is None
        assert tool["output"]["stdout"] == server.prefix + suffix + "\n"
    (item,) = state["interjections"]
    assert item["run"] == run["id"] and item["session"] == agent["session"]
    assert item["agent"] == agent["id"] and item["delivered"]
    assert not item["withdrawn"] and item["text"] == server.prefix + "-interjection"
    assert dialogue(server.requests[0]["messages"]) == expected(server.prefix)[:1]
    paired(server.requests[1]["messages"], server, http=True)


def blocked_round(terminal, server):
    terminal.ready()
    initial = snapshot(terminal.journal)
    (agent,) = initial["agents"].values()
    assert request_counts(initial) == (0, 0) and initial["tasks"] == {}
    terminal.input(default=True)
    terminal.command("/yolo on")
    wait(
        terminal,
        server,
        lambda: (
            snapshot(terminal.journal)
            .get("approval", {})
            .get("agents", {})
            .get(str(agent["id"]), {})
            .get("yolo")
            is True
        ),
        "YOLO 持久确认，准入两个受管 process",
    )
    terminal.send("\x17i")
    terminal.command(server.prefix + "-original")
    wait(terminal, server, server.entered.exists, "首真实工具写入 entered")
    server.timeline["entered"] = time.monotonic()
    started = snapshot(terminal.journal)
    (run,) = started["runs"].values()
    active = run["id"], run["task"], run["lease"]
    assert run["state"] == "ExecutingTools", run
    assert len(run["requests"]) == len(server.requests) == 1
    wait(
        terminal,
        server,
        lambda: server.prefix + "-partial" in terminal.visible(),
        "工具期间屏幕出现 partial",
    )
    terminal.send("\x17i")
    terminal.command(server.prefix + "-interjection")
    server.timeline["interjection_sent"] = time.monotonic()
    print("等待：释放工具前保留 150ms 真实插话持久窗口", flush=True)
    time.sleep(0.15)
    wait(
        terminal,
        server,
        lambda: bool(snapshot(terminal.journal).get("interjections")),
        "插话 pending 持久确认",
    )
    wait(
        terminal,
        server,
        lambda: (
            "等待工具组收尾" in terminal.visible()
            and server.prefix + "-interjection" in terminal.visible()
        ),
        "实际屏幕显示插话等待工具组收尾",
    )
    blocked = snapshot(terminal.journal)
    (item,) = blocked["interjections"]
    assert item["run"] == active[0] and not item["delivered"]
    assert not item["withdrawn"] and item["text"] == server.prefix + "-interjection"
    assert len(server.requests) == 1 and not server.release.exists()
    assert blocked["runs"][str(active[0])]["state"] == "ExecutingTools"
    (first,) = [tool for tool in blocked["tools"] if tool["id"] == call_ids(server)[0]]
    assert first["state"] == "running" and first["finished_ms"] is None, first
    assert first["run"] == active[0]
    server.timeline["pending_observed"] = time.monotonic()
    server.release.touch()
    wait(
        terminal,
        server,
        lambda: completed(snapshot(terminal.journal)),
        "原工具批次收尾后同 Run 完成",
    )
    wait(
        terminal,
        server,
        lambda: all(
            server.prefix + suffix in terminal.visible()
            for suffix in ("-partial", "-complete")
        ),
        "屏幕保留 partial 与 complete",
    )
    saved = snapshot(terminal.journal)
    verify(saved, active, agent, server)
    times = server.timeline
    assert (
        times["entered"]
        <= times["interjection_sent"]
        <= times["pending_observed"]
        <= times["second_http"]
    )
    print("观测时间线：" + json.dumps(times), flush=True)
    terminal.finish()
    verify(snapshot(terminal.journal), active, agent, server)
    return saved, active, agent


def restored_round(terminal, server, saved, active, agent):
    terminal.ready()
    terminal.input(default=True)
    wait(
        terminal,
        server,
        lambda: all(
            server.prefix + suffix in terminal.visible()
            for suffix in ("-partial", "-complete")
        ),
        "恢复屏幕两段原正文",
    )
    print("等待：恢复后连续 500ms 保留全部工具及插话，HTTP 仍为 2", flush=True)
    until = time.monotonic() + 0.5
    while time.monotonic() < until:
        assert time.monotonic() < terminal.deadline, "整轮 120 秒超时"
        terminal.pump()
        assert terminal.process.poll() is None, "恢复进程提前退出"
        current = snapshot(terminal.journal)
        assert request_counts(current) == request_counts(saved) == (1, 2)
        for key in ("runs", "turns", "tools", "interjections"):
            assert current[key] == saved[key], (key, current[key])
        assert messages(current, agent) == messages(saved, agent)
        verify(current, active, agent, server)
    terminal.finish()
    verify(snapshot(terminal.journal), active, agent, server)


def run():
    deadline = time.monotonic() + 120
    previous = signal.signal(signal.SIGALRM, timed_out)
    signal.setitimer(signal.ITIMER_REAL, 120)
    server = worker = None
    try:
        with tempfile.TemporaryDirectory(prefix="magumu-interruption-tools-") as root:
            directory = Path(root)
            server = ModelServer("tools-" + secrets.token_hex(4))
            server.RequestHandlerClass = ToolHandler
            server.entered = directory / "entered"
            server.release = directory / "releaseflag"
            server.second_done = directory / "second_done"
            server.journal = directory / "journal.jsonl"
            server.timeline = {}
            worker = threading.Thread(target=server.serve_forever, daemon=True)
            worker.start()
            config = configuration(root, server)
            value = json.loads(config.read_text(encoding="utf-8"))
            for role in value["roles"]:
                role.update(tools=["process.exec"], execute=True, confirm_write=False)
            assert value["resources"]["filesystem_floor_bytes"] == 1
            config.write_text(json.dumps(value), encoding="utf-8")
            saved = None
            for restoring in (False, True):
                terminal = None
                succeeded = False
                try:
                    terminal = Terminal(root, config, deadline)
                    if restoring:
                        restored_round(terminal, server, *saved)
                    else:
                        saved = blocked_round(terminal, server)
                    succeeded = True
                finally:
                    # 先释放真实工具，再处理终端进程组。
                    server.release.touch()
                    if terminal is not None:
                        try:
                            if not succeeded:
                                terminal.failure()
                                print("SSE 失败详情：", server.errors, flush=True)
                        finally:
                            terminal.cleanup()
            server.check()
    finally:
        if server is not None:
            if hasattr(server, "release") and server.release.parent.exists():
                server.release.touch()
            if worker is not None and worker.is_alive():
                server.shutdown()
            server.server_close()
        if worker is not None:
            worker.join(timeout=3)
            assert not worker.is_alive(), "SSE 线程未关闭"
        signal.setitimer(signal.ITIMER_REAL, 0)
        signal.signal(signal.SIGALRM, previous)
    print("PTY PASS：工具原序配对、同 Run 插话、精确用量及零新增请求恢复")


if __name__ == "__main__":
    run()
