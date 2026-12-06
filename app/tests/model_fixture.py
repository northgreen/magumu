"""显式回环脚本模型；测试持有服务生命周期，不依赖生产默认模型。"""

from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import threading
import time


@contextmanager
def scripted_model(directory, observations=None):
    """真实工具调用之后逐词返回结果，保留取消与终端流式观测窗口。"""

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_args):
            pass

        def do_POST(self):
            request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            if observations is not None:
                # 测试调用者持有原始回环请求，恢复验证可独立统计HTTP次数。
                observations.append(request)
            tools = {
                tool["function"]["name"]: tool["function"]["name"]
                for tool in request.get("tools", [])
            }

            def tool_name(name):
                return tools.get(name) or tools.get("t_" + name.encode().hex())

            last = next(
                message
                for message in reversed(request["messages"])
                if not message.get("content", "").startswith("Runtime context (")
            )
            observed_list = last["role"] == "tool" and any(
                call.get("id") == last.get("tool_call_id")
                and call.get("function", {}).get("name")
                in {"fs.list", "t_" + "fs.list".encode().hex()}
                for message in request["messages"]
                for call in message.get("tool_calls", [])
            )
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()

            def event(delta):
                value = {"choices": [{"delta": delta}]}
                self.wfile.write(("data: " + json.dumps(value) + "\n\n").encode())
                self.wfile.flush()

            try:
                if last["role"] == "user":
                    event(
                        {
                            "tool_calls": [
                                {
                                    "index": 0,
                                    "id": "fixture-list",
                                    "function": {
                                        "name": tool_name("fs.list"),
                                        "arguments": '{"path":"."}',
                                    },
                                }
                            ]
                        }
                    )
                else:
                    text = "Fixture completed. Observed tool result: " + last["content"]
                    for word in text.split(" "):
                        event({"content": word + " "})
                        time.sleep(0.012)
                    completion = tool_name("task_complete")
                    if observed_list and completion:
                        event(
                            {
                                "tool_calls": [
                                    {
                                        "index": 0,
                                        "id": "fixture-complete",
                                        "type": "function",
                                        "function": {
                                            "name": completion,
                                            "arguments": json.dumps(
                                                {"summary": "Observed fs.list"}
                                            ),
                                        },
                                    }
                                ]
                            }
                        )
                self.wfile.write(b"data: [DONE]\n\n")
            except (BrokenPipeError, ConnectionResetError):
                # 被取消的真实流由宿主收尾，夹具仅回收连接。
                pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    worker = threading.Thread(target=server.serve_forever, daemon=True)
    worker.start()
    configuration = Path(directory) / "fixture-config.json"
    configuration.write_text(
        json.dumps(
            {
                "roles": [
                    {
                        "name": role,
                        "system_prompt": "isolated fixture",
                        "tools": ["fs.list"],
                    }
                    for role in ["implementer", "reviewer"]
                ],
                "providers": [
                    {
                        "name": "local",
                        "adapter": "openai-chat-completions",
                        "endpoint": f"http://127.0.0.1:{server.server_port}/generate",
                        "models": [
                            {
                                "name": "demo",
                                "model": "scripted",
                                "context_length": 32768,
                            }
                        ],
                    }
                ],
            }
        )
    )
    try:
        yield configuration
    finally:
        server.shutdown()
        server.server_close()
        worker.join(timeout=3)
