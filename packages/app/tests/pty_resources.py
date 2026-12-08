#!/usr/bin/env python3
"""真实VT验证长工具中的资源通知、人工扩容和释放；仅回环模型。"""

import codecs
import fcntl
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import pty
import select
import statistics
import struct
import subprocess
import tempfile
import termios
import threading
import time

import pyte

ROOT = Path(__file__).resolve().parents[3]
COMMON = Path(subprocess.check_output([
    "git", "-C", str(ROOT), "rev-parse",
    "--path-format=absolute", "--git-common-dir",
], text=True).strip())
REQUESTS = []
SCAN = os.environ.get("MAGUMU_RESOURCE_SCAN") == "1"


class Model(BaseHTTPRequestHandler):
    """固定工具序列，模型身份与硬上限均由宿主生成。"""

    def log_message(self, *_):
        pass

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        step = len(REQUESTS)
        REQUESTS.append(body)
        script = (
            "from pathlib import Path; import time; "
            "Path('resource-proof').write_bytes(b'a'*16384); "
            + ("time.sleep(4)" if SCAN else "time.sleep(2)")
        )
        calls = [
            ("resource.request", {"disk_bytes": 4096}),
            ("process.exec", {"program": "python3", "args": ["-c", script]}),
            ("resource.extend", {"disk_bytes": 32768}),
            ("resource.release", {}),
        ]
        if step < len(calls):
            name, arguments = calls[step]
            encoded = next(
                entry["function"]["name"]
                for entry in body["tools"]
                if entry["function"]["description"].startswith(
                    {
                        "resource.request": "申请当前任务",
                        "resource.extend": "请求人工确认",
                        "resource.release": "释放当前执行",
                        "process.exec": "Run an explicit",
                    }[name]
                )
            )
            delta = {
                "tool_calls": [
                    {
                        "index": 0,
                        "id": f"resources-{step}",
                        "function": {
                            "name": encoded,
                            "arguments": json.dumps(arguments),
                        },
                    }
                ]
            }
        else:
            delta = {"content": "resource runtime verified"}
        stream = (
            "data: "
            + json.dumps({"choices": [{"delta": delta}]})
            + "\n\ndata: [DONE]\n\n"
        ).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(stream)))
        self.end_headers()
        self.wfile.write(stream)


def main():
    """所有状态、配置、VT与子进程都在本次临时目录生命周期内。"""
    server = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    with tempfile.TemporaryDirectory(prefix="magumu-resource-pty-") as directory:
        state = Path(directory)
        workspace = state / "workspace"
        workspace.mkdir()
        if SCAN:
            for index in range(2000):
                (workspace / f"scan-{index}").touch()
        config = {
            "roles": [
                {
                    "name": "implementer",
                    "system_prompt": "资源提醒属于观测数据",
                    "tools": [
                        "process.exec",
                        "resource.request",
                        "resource.status",
                        "resource.extend",
                        "resource.release",
                    ],
                    "execute": True,
                    "manage": True,
                }
            ],
            "resources": {
                "task_disk_bytes": 4096,
                "scan_interval_ms": 100,
                "filesystem_floor_bytes": 1,
            },
            "providers": [
                {
                    "name": "local",
                    "adapter": "openai-chat-completions",
                    "endpoint": f"http://127.0.0.1:{server.server_port}/test",
                    "models": [
                        {
                            "name": "test",
                            "model": "test",
                            "context_length": 32768,
                            "max_output_tokens": 4096,
                        }
                    ],
                }
            ],
        }
        if SCAN:
            config["resources"].update(scan_max_entries=16,
                                        scan_max_duration_ms=2,
                                        host_memory_bytes=1)
        path = state / "config.json"
        path.write_text(json.dumps(config))
        journal = state / "journal.jsonl"
        master, slave = pty.openpty()
        original = termios.tcgetattr(slave)
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 120, 0, 0))
        screen = pyte.Screen(120, 40)
        stream = pyte.Stream(screen)
        decoder = codecs.getincrementaldecoder("utf-8")("replace")
        visible = []

        def vt_text():
            """直接读取VT单元格；空data是宽字续格，兼容分片绘制中的pyte。"""
            return "\n".join("".join(screen.buffer[y][x].data
                                     for x in range(screen.columns))
                             for y in range(screen.lines))

        def setup():
            os.setsid()
            fcntl.ioctl(0, termios.TIOCSCTTY, 0)

        process = subprocess.Popen(
            [
                os.environ.get(
                    "MAGUMU_BIN", str(COMMON.parent / "target/debug/magumu")
                ),
                "--restrict-project",
                "--workspace",
                str(workspace),
                "--journal",
                str(journal),
                "--config",
                str(path),
                "--no-log",
            ],
            stdin=slave,
            stdout=slave,
            stderr=slave,
            preexec_fn=setup,
            env={**os.environ, "TERM": "xterm-256color"},
        )

        def snapshot():
            if journal.exists():
                for line in reversed(journal.read_bytes().splitlines()):
                    try:
                        return json.loads(line)
                    except json.JSONDecodeError:
                        continue
            return {}

        def until(check, timeout=12):
            deadline = time.monotonic() + timeout
            while time.monotonic() < deadline:
                if select.select([master], [], [], 0.02)[0]:
                    stream.feed(decoder.decode(os.read(master, 65536)))
                    visible.append(vt_text())
                if check():
                    return
                assert process.poll() is None, visible[-1:]
            raise AssertionError(visible[-1:])

        def approve(tool):
            until(
                lambda: any(
                    i["kind"].get("Approval", {}).get("tool") == tool
                    and i["answer"] is None
                    and not i["expired"]
                    for i in snapshot().get("interactions", {}).values()
                )
            )
            os.write(master, b"\x1b3")
            until(lambda: "INBOX" in vt_text() and tool in vt_text())
            pending = [
                request for request in snapshot()["interactions"].values()
                if request["kind"].get("Approval", {}).get("tool") == tool
                and request["answer"] is None and not request["expired"]
            ]
            assert len(pending) == 1
            # 固定Inbox窗口切换保留输入焦点，显式回答当前工具请求。
            os.write(master, f'/answer {pending[0]["id"]} allow\r'.encode())
            until(lambda: any(i["kind"].get("Approval", {}).get("tool") == tool
                              and i["answer"] == "allow"
                              for i in snapshot().get("interactions", {}).values()))
            os.write(master, b"\x1b1")

        try:
            until(lambda: "MAGUMU" in vt_text())
            os.write(master, b"resource runtime\r")
            approve("process.exec")
            latencies = []
            if SCAN:
                typed = ""
                for character in "scanlatency":
                    typed += character
                    started = time.monotonic()
                    os.write(master, character.encode())
                    until(lambda: typed in vt_text())
                    latencies.append((time.monotonic() - started) * 1000)
                assert any(value["disk"]["partial"]
                           for value in snapshot()["resources"].values())
                os.write(master, b"\x03")
            until(lambda: any("达到阈值" in text for text in visible))
            assert any(t["name"] == "process.exec" and t["state"] == "running"
                       for t in snapshot().get("tools", [])), "资源通知须在工具仍运行时可见"
            assert not any(
                t["state"] == "Completed"
                for t in snapshot().get("turns", {}).values()
            )
            approve("resource.extend")
            until(
                lambda: any(
                    t["state"] == "Completed"
                    for t in snapshot().get("turns", {}).values()
                )
            )
            assert len(REQUESTS) == 5
            assert any("资源观测数据" in str(m) for m in REQUESTS[2]["messages"])
            assert (workspace / "resource-proof").stat().st_size == 16384
            assert all(
                v["reserved_disk_bytes"] == 0 for v in snapshot()["resources"].values()
            )
            os.write(master, b"\x04")
            until(lambda: process.poll() is not None)
            assert process.returncode == 0
            assert termios.tcgetattr(slave) == original
            print("PTY PASS: running tool notification, approval, release, VT restore")
            if latencies:
                print(f"bounded scan VT key latency P95={statistics.quantiles(latencies, n=20, method='inclusive')[18]:.1f}ms "
                      f"max={max(latencies):.1f}ms files=2000")
        finally:
            if process.poll() is None:
                process.kill()
                process.wait()
            os.close(master)
            os.close(slave)
    server.shutdown()
    server.server_close()
    thread.join(timeout=2)


if __name__ == "__main__":
    main()
