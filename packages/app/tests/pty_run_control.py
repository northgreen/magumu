#!/usr/bin/env python3
"""真实 PTY、HTTP 与临时 Journal 的插话、Esc、clear 行为门禁。"""
import fcntl
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import pty
import select
import struct
import subprocess
import sys
import tempfile
import termios
import threading
import time

from journal_snapshot import read_snapshot

ROOT = Path(__file__).resolve().parents[3]
TARGET = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
REQUESTS = []
MODEL_WAITING = threading.Event()


class Model(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        REQUESTS.append(request)
        text = json.dumps(request["messages"], ensure_ascii=False)
        if "model-cancel" in text:
            MODEL_WAITING.set()
            time.sleep(2)
        tool_results = [m for m in request["messages"] if m["role"] == "tool"]
        if "approval-stop" in text or not tool_results and "tool-interrupt-test" in text:
            name = next(t["function"]["name"] for t in request["tools"]
                        if t["function"]["name"] in (
                            "process.exec", "t_" + "process.exec".encode().hex()))
            delta = {"tool_calls": [{"index": 0, "id": "ordered-process",
                      "type": "function", "function": {"name": name,
                      "arguments": json.dumps({"program": sys.executable,
                      "args": ["-c", "import time;time.sleep(1.2);print('TOOL_DONE')"]})}}]}
            finish = "tool_calls"
        else:
            delta = {"content": "OLD_SENTINEL" if "tool-interrupt-test" in text
                     else "fresh-session-result"}
            finish = "stop"
        body = ("data: " + json.dumps({"choices": [{"delta": delta,
                 "finish_reason": finish}]}) + "\n\ndata: [DONE]\n\n").encode()
        try:
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        except (BrokenPipeError, ConnectionResetError):
            pass


def main():
    server = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    with tempfile.TemporaryDirectory(prefix="magumu-run-control-") as directory:
        root = Path(directory)
        config = {
            "roles": [{"name": "worker", "system_prompt": "运行控制测试",
                       "tools": ["process.exec", "history.read"],
                       "execute": True, "confirm_write": True}],
            "providers": [{"name": "local", "adapter": "openai-chat-completions",
                           "endpoint": f"http://127.0.0.1:{server.server_port}/v1/chat/completions",
                           "options": {"prompt_cache": {"key_mode": "enabled"}},
                           "models": [{"name": "test", "model": "test",
                                       "context_length": 32768, "max_output_tokens": 4096}]}],
        }
        path = root / "config.json"
        path.write_text(json.dumps(config))
        journal = root / "journal.jsonl"
        master, slave = pty.openpty()
        original = termios.tcgetattr(slave)
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 32, 120, 0, 0))

        def setup():
            os.setsid()
            fcntl.ioctl(0, termios.TIOCSCTTY, 0)

        environment = {
            **os.environ,
            "TERM": "xterm-256color",
            "HOME": str(root / "home"),
            "XDG_CONFIG_HOME": str(root / "config"),
            "XDG_STATE_HOME": str(root / "state"),
            "XDG_CACHE_HOME": str(root / "cache"),
        }
        process = subprocess.Popen([
            os.environ.get(
                "MAGUMU_BIN", str(TARGET / "debug/magumu")
            ),
            "--restrict-project",
            "--workspace", directory, "--journal", str(journal),
            "--config", str(path),
        ], stdin=slave, stdout=slave, stderr=slave, preexec_fn=setup,
            env=environment)
        output = bytearray()

        def snapshot():
            if not journal.with_suffix(".sqlite").exists():
                return {}
            return read_snapshot(journal)

        def until(check, seconds=15):
            deadline = time.monotonic() + seconds
            while time.monotonic() < deadline:
                ready, _, _ = select.select([master], [], [], 0.02)
                if ready:
                    output.extend(os.read(master, 65536))
                if check():
                    return
                assert process.poll() is None, output[-3000:]
            state = snapshot()
            raise AssertionError({
                "requests": len(REQUESTS), "agents": state.get("agents"),
                "notices": state.get("notices"), "terminal": output[-3000:],
            })

        def agent():
            return next(iter(snapshot().get("agents", {}).values()), {})

        def idle():
            return bool(agent()) and agent().get("current") is None

        try:
            until(lambda: b"MAGUMU" in output)
            os.write(master, b"/yolo on --workspace\r")
            until(lambda: snapshot().get("approval", {}).get("workspace", {}).get("yolo"))
            os.write(master, b"tool-interrupt-test\r")
            until(lambda: any(t["state"] == "running" for t in snapshot().get("tools", [])))
            os.write(master, b"/interject ordered-interjection\r")
            until(lambda: len(REQUESTS) == 2 and idle())
            messages = REQUESTS[1]["messages"]
            positions = [i for i, m in enumerate(messages)
                         if m["role"] == "user" and "ordered-interjection" in m.get("content", "")]
            assert len(positions) == 1
            assert any(m["role"] == "tool" for m in messages[:positions[0]])
            old = agent()["session"]
            os.write(master, b"/clear\r\r")
            until(lambda: agent().get("session") != old)
            assert "OLD_SENTINEL" in json.dumps(snapshot()["sessions"][str(old)])
            os.write(master, b"fresh-request\r")
            until(lambda: len(REQUESTS) == 3 and idle()
                  and len(snapshot().get("runs", {})) >= 2)
            assert "OLD_SENTINEL" not in json.dumps(REQUESTS[2]["messages"])
            assert REQUESTS[0]["prompt_cache_key"] != REQUESTS[2]["prompt_cache_key"]
            os.write(master, b"model-cancel\r")
            until(MODEL_WAITING.is_set)
            os.write(master, b"\x1b")
            until(lambda: idle() and any(r["state"] == "Cancelled"
                                        for r in snapshot().get("runs", {}).values()))
            assert len(REQUESTS) == 4
            current = agent()["session"]
            os.write(master, b"/clear\r\r")
            until(lambda: agent().get("session") != current)
            os.write(master, b"/yolo off --workspace\r")
            until(lambda: snapshot().get("approval", {}).get("workspace", {}).get("yolo") is False)
            os.write(master, b"approval-stop\r")
            until(lambda: any(not i["expired"] and i.get("answer") is None
                              for i in snapshot().get("interactions", {}).values()))
            os.write(master, b"\x1b")
            time.sleep(0.1)
            assert not idle(), "模态 Esc 应先关闭浮窗"
            os.write(master, b"\x1b")
            until(idle)
            assert all(i["expired"] for i in snapshot()["interactions"].values())
            os.write(master, b"\x04")
            process.wait(timeout=10)
            assert process.returncode == 0
            assert termios.tcgetattr(slave) == original
            requests_before = len(REQUESTS)
            state_before = snapshot()
            output.clear()
            process = subprocess.Popen(
                process.args, stdin=slave, stdout=slave, stderr=slave,
                preexec_fn=setup, env=environment,
            )
            until(lambda: b"MAGUMU" in output)
            deadline = time.monotonic() + 1
            while time.monotonic() < deadline:
                ready, _, _ = select.select([master], [], [], 0.02)
                if ready:
                    output.extend(os.read(master, 65536))
                assert process.poll() is None, output[-3000:]
                assert len(REQUESTS) == requests_before, "restart issued HTTP"
            assert idle(), "restart resumed cancelled work"
            assert snapshot()["runs"] == state_before["runs"]
            os.write(master, b"\x04")
            process.wait(timeout=10)
            assert process.returncode == 0
            assert termios.tcgetattr(slave) == original
            print(
                "PTY PASS: ordered interjection, clear/cache, model Esc, "
                "modal/approval drain, restart quiet (1s, zero HTTP)"
            )
        finally:
            if process.poll() is None:
                process.kill()
                process.wait()
            os.close(master)
            os.close(slave)
            server.shutdown()
            server.server_close()


if __name__ == "__main__":
    main()
