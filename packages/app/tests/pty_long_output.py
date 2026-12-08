#!/usr/bin/env python3
"""本地模型读取长文档后输出最终答案，验证预算投影与真实终端底部可见"""

import fcntl
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import pty
import re
import select
import struct
import subprocess
import tempfile
import termios
import threading
import time

from fixtures.semantic_pty_support import environment

ROOT = Path(__file__).resolve().parents[3]
COMMON = Path(subprocess.check_output([
    "git", "-C", str(ROOT), "rev-parse",
    "--path-format=absolute", "--git-common-dir",
], text=True).strip())
OBSERVED = {"projected": False}


class Model(BaseHTTPRequestHandler):
    """发起四次真实文件读取，再确认预算投影并流出长中文最终回复。"""

    def log_message(self, format, *args):
        pass

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        results = [m for m in request["messages"] if m["role"] == "tool"]
        if results:
            OBSERVED["projected"] = any(
                "source_message" in m["content"] for m in results
            )
            delta = {
                "content": "这是一段包含中文和 longword 的最终分析。" * 250
                + "\nFINAL_RESULT_VISIBLE"
            }
        elif not request.get("tools"):
            delta = {"content": "已读取文档，待完成分析。"}
        else:
            readers = [
                tool["function"]["name"]
                for tool in request["tools"]
                if "start_line" in tool["function"]["parameters"].get("properties", {})
            ]
            assert len(readers) == 1, "按读取Schema选择工具，文案变化不能改变调用身份"
            name = readers[0]
            delta = {
                "tool_calls": [
                    {
                        "index": i,
                        "id": f"read-{i}",
                        "function": {
                            "name": name,
                            "arguments": json.dumps({"path": f"doc{i}.md"}),
                        },
                    }
                    for i in range(4)
                ]
            }
        body = (
            "data: "
            + json.dumps({"choices": [{"delta": delta}]})
            + "\n\ndata: [DONE]\n\n"
        ).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def main():
    """临时生成四份长文档，验证原文/最终回复并回收模型线程和PTY。"""
    server = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        with tempfile.TemporaryDirectory(prefix="magumu-long-") as directory:
            root = Path(directory)
            for i in range(4):
                (root / f"doc{i}.md").write_text("中文文档 原始内容与代码符号\n" * 500)
            config = {
                "roles": [
                    {
                        "name": "reader",
                        "system_prompt": "只读文件并分析",
                        "tools": ["fs.read", "history.read"],
                    }
                ],
                "providers": [
                    {
                        "name": "local",
                        "adapter": "openai-chat-completions",
                        "models": [
                            {
                                "name": "test",
                                "model": "test",
                                "context_length": 14000,
                                "max_output_tokens": 1024,
                                "output_limit": 1024,
                            }
                        ],
                        "endpoint": f"http://127.0.0.1:{server.server_port}/v1/chat/completions",
                    }
                ],
            }
            path = root / "config.json"
            path.write_text(json.dumps(config))
            journal = root / "session.jsonl"
            master, slave = pty.openpty()
            original = termios.tcgetattr(slave)
            fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 28, 100, 0, 0))

            def setup():
                os.setsid()
                fcntl.ioctl(0, termios.TIOCSCTTY, 0)

            process = subprocess.Popen(
                [
                    os.environ.get(
                        "MAGUMU_BIN", str(COMMON.parent / "target/debug/magumu")
                    ),
                    "--restrict-project",
                    "--config",
                    str(path),
                    "--journal",
                    str(journal),
                    "--workspace",
                    directory,
                ],
                stdin=slave,
                stdout=slave,
                stderr=slave,
                preexec_fn=setup,
                env=environment(root),
            )
            output = bytearray()

            def snapshot():
                """读取最后可解析Journal记录，屏幕断言不代替任务完成状态。"""
                if not journal.exists():
                    return {}
                for line in reversed(journal.read_bytes().splitlines()):
                    try:
                        return json.loads(line)
                    except json.JSONDecodeError:
                        pass
                return {}

            def visible():
                return re.sub(rb"\x1b\[[0-?]*[ -/]*[@-~]", b"", bytes(output))

            def until(check):
                deadline = time.monotonic() + 10
                while time.monotonic() < deadline:
                    ready, _, _ = select.select([master], [], [], 0.03)
                    if ready:
                        output.extend(os.read(master, 65536))
                    if check():
                        return
                    assert process.poll() is None, output[-2000:]
                raise AssertionError(output[-4000:])

            try:
                until(lambda: b"MAGUMU" in output)
                os.write(master, "分析文档\r".encode())
                until(
                    lambda: any(
                        t["state"] in ("Completed", "Failed")
                        for t in snapshot().get("turns", {}).values()
                    )
                )
                s = snapshot()
                assert (
                    next(iter(s["turns"].values()))["state"] == "Completed"
                ), s.get("notices")
                assert not s["tasks"], "普通会话不能产生显式Task"
                assert OBSERVED["projected"], "长工具结果未执行预算投影"
                assert len(s["tools"]) == 4 and all(
                    t["state"] == "completed" for t in s["tools"]
                )
                until(
                    lambda: (
                        b"FINAL_RESULT_VISIBLE" in visible()
                        and "本轮会话已完成".encode() in visible()
                    )
                )
                os.write(master, b"\x04")
                process.wait(timeout=8)
                assert process.returncode == 0
                assert termios.tcgetattr(slave) == original
                print(
                    "PTY PASS: four large tool results -> budget-safe request -> final reply and completion visible"
                )
            finally:
                if process.poll() is None:
                    process.kill()
                    process.wait()
                os.close(master)
                os.close(slave)
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=2)


if __name__ == "__main__":
    main()
