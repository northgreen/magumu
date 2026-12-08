#!/usr/bin/env python3
"""隔离回环模型、真实 PTY 与 Journal 共同验收任务审查和返工。"""

from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import secrets
import tempfile
import threading

from pty_turn_task import Terminal, cli, configuration, isolated_environment


def original_name(name):
    """恢复适配器的 HTTP 安全工具名，仅供脚本模型匹配协议。"""
    if name.startswith("t_"):
        try:
            return bytes.fromhex(name[2:]).decode("utf-8")
        except (ValueError, UnicodeError):
            pass
    return name


def verdict_arguments(schema, passed, token):
    """依据公开 Schema 提交真实 verdict，宿主负责绑定目标身份。"""
    properties = schema.get("properties", {})
    assert set(properties) == {"accepted", "reason"}, properties
    assert set(schema["required"]) == {"accepted", "reason"}, schema
    assert properties["accepted"]["type"] == "boolean", properties
    assert properties["reason"]["type"] == "string", properties
    assert schema.get("additionalProperties") is False, schema
    return {
        "accepted": passed,
        "reason": f"{token}: {'verified' if passed else 'rework required'}",
    }


@contextmanager
def review_model(token, reject_once):
    """执行者提交成果，独立 reviewer 首轮可驳回，下一轮通过。"""
    requests, errors = [], []
    counts = {"execution": 0, "review": 0}

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_args):
            pass

        def do_POST(self):
            try:
                self.respond()
            except Exception as error:
                errors.append(repr(error))
                self.send_error(500)

        def respond(self):
            length = int(self.headers["Content-Length"])
            request = json.loads(self.rfile.read(length))
            requests.append(request)
            tools = {
                original_name(t["function"]["name"]): t["function"]
                for t in request.get("tools", [])
            }
            if "task_review" in tools:
                function = tools["task_review"]
                counts["review"] += 1
                passed = not reject_once or counts["review"] > 1
                arguments = verdict_arguments(
                    function["parameters"], passed, token,
                )
            else:
                assert "task_complete" in tools, list(tools)
                function = tools["task_complete"]
                counts["execution"] += 1
                arguments = {"summary": f"{token}: execution result"}
            call = {
                "index": 0,
                "id": secrets.token_hex(8),
                "type": "function",
                "function": {
                    "name": function["name"],
                    "arguments": json.dumps(arguments),
                },
            }
            event = {
                "choices": [
                    {
                        "delta": {"tool_calls": [call]},
                        "finish_reason": "tool_calls",
                    }
                ]
            }
            body = ("data: " + json.dumps(event) + "\n\ndata: [DONE]\n\n").encode()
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
        yield server.server_port, requests, counts, errors
    finally:
        server.shutdown()
        server.server_close()
        worker.join(timeout=3)
        assert not worker.is_alive(), "model server leaked"


def task_by_title(terminal, token):
    return next(
        (
            task
            for task in terminal.snapshot().get("tasks", {}).values()
            if task["title"].startswith(token)
        ),
        None,
    )


def run_case(binary, automatic):
    token = secrets.token_hex(8)
    with tempfile.TemporaryDirectory(prefix="magumu-task-review-") as name:
        root = Path(name)
        environment = isolated_environment(root)
        with review_model(token, automatic) as (port, requests, counts, errors):
            config_path = configuration(root, port)
            # 沿同一配置源添加真实 reviewer 角色，模型与工作区由宿主选择。
            body = config_path.read_text().split("\n", 1)[1]
            assert body.endswith(",\n}\n"), body
            config = json.loads(body.removesuffix(",\n}\n") + "\n}\n")
            config["roles"].append(
                {
                    "name": "reviewer",
                    "system_prompt": "核对成果证据并调用 task_review 提交结论",
                    "tools": [],
                    "permissions": [],
                }
            )
            config["max_steps"] = None
            config_path.write_text(json.dumps(config), encoding="utf-8")
            cli(
                binary,
                root,
                environment,
                "config",
                "check",
                "--config",
                str(config_path),
            )
            terminal = Terminal(binary, root, environment)
            try:
                terminal.until(
                    lambda: "MAGUMU" in terminal.visible()
                    or "项目信任审查" in terminal.visible(),
                    "task review trust admission",
                )
                if "项目信任审查" in terminal.visible():
                    terminal.send("1")
                terminal.until(
                    lambda: "MAGUMU" in terminal.visible(), "task review startup"
                )
                if automatic:
                    terminal.send("/yolo on --workspace\r")
                    terminal.until(
                        lambda: (
                            terminal.snapshot()
                            .get("approval", {})
                            .get("workspace", {})
                            .get("yolo")
                            is True
                        ),
                        "YOLO persisted before task admission",
                    )
                terminal.send(
                    f"/task --max-model-requests 4 -- {token}|"
                    "审查全部执行证据\r"
                )
                expected = "Completed" if automatic else "AwaitingReview"
                terminal.until(
                    lambda: (
                        (task_by_title(terminal, token) or {})
                        .get("state") == expected
                        and terminal.idle()
                    ),
                    f"task reached {expected}",
                )
                task = task_by_title(terminal, token)
                terminal.send("\x1b2")
                terminal.until(
                    lambda: token in terminal.visible()
                    and f"v{task['revision']}" in terminal.visible(),
                    "task graph displays the current task revision",
                )
                if automatic:
                    assert "自动审查" in terminal.visible(), terminal.visible()
                    assert counts == {"execution": 2, "review": 2}, counts
                    assert task["usage"]["model_requests"] == 4, task
                    assert task["budget"]["max_model_requests"] == 4, task
                    state = terminal.snapshot()
                    metadata = state["task_metadata"]
                    reviews = metadata[str(task["id"])]["reviews"]
                    assert len(reviews) == 2, reviews
                    assert [r["verdict"]["accepted"] for r in reviews] == [
                        False, True,
                    ], reviews
                    assert all(r["automatic"] for r in reviews), reviews
                    runs = state["runs"]
                    for review in reviews:
                        run = runs[str(review["run"])]
                        binding = metadata[str(run["task"])]["review_of"]
                        assert binding["task"] == task["id"], binding
                        assert binding["artifact"] == review["artifact"]
                        assert binding["executor"] != run["agent"], binding
                        assert review["reviewer"] == run["agent"], review
                    review_tools = [
                        tool
                        for tool in terminal.snapshot().get("tools", [])
                        if tool["name"] == "task_review"
                    ]
                    assert len(review_tools) == 2, review_tools
                    assert all(
                        tool.get("error") is None for tool in review_tools
                    ), review_tools
                else:
                    assert "待审查" in terminal.visible(), terminal.visible()
                    assert counts == {"execution": 1, "review": 0}, counts
                    terminal.send(f"/accept {task['id']}\r")
                    terminal.until(
                        lambda: task_by_title(terminal, token)["state"]
                        == "Completed",
                        "manual review accepted",
                    )
                terminal.settled(requests, 4 if automatic else 1)
                terminal.shutdown()
                assert not errors, errors
                print(
                    f"PTY PASS: review automatic={automatic}, "
                    f"HTTP={len(requests)}, counts={counts}",
                    flush=True,
                )
            finally:
                terminal.close()


def main():
    binary = Path(os.environ["MAGUMU_BIN"])
    assert binary.is_absolute() and binary.is_file(), binary
    for automatic in (False, True):
        print(f"PTY WAIT: review automatic={automatic}", flush=True)
        run_case(binary, automatic)


if __name__ == "__main__":
    main()
