#!/usr/bin/env python3
"""真实PTY与回环模型：精确授权、实际文件修改与模型续接。"""

import fcntl
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import pty
import select
import struct
import subprocess
import tempfile
import termios
import threading
import time

ROOT = Path(__file__).resolve().parents[3]
COMMON = Path(subprocess.check_output([
    "git", "-C", str(ROOT), "rev-parse",
    "--path-format=absolute", "--git-common-dir",
], text=True).strip())


class Model(BaseHTTPRequestHandler):
    """先发出fs.patch请求，只有实际工具结果返回后才给最终文本。"""

    def log_message(self, format, *args):
        pass

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        calls = [m for m in request["messages"] if m["role"] == "tool"]
        if calls:
            delta = {"content": "approved change verified"}
        else:
            tool = next(
                t["function"]["name"]
                for t in request["tools"]
                if t["function"]["description"].startswith("Replace exact")
            )
            delta = {
                "tool_calls": [
                    {
                        "index": 0,
                        "id": "write-proof",
                        "function": {
                            "name": tool,
                            "arguments": json.dumps(
                                {
                                    "path": "proof.txt",
                                    "expected": "",
                                    "replacement": "approved content",
                                }
                            ),
                        },
                    }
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


def main(mode="manual"):
    """每个授权模式使用临时文件和Journal；最终回收PTY与宿主子进程。"""
    server = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    with tempfile.TemporaryDirectory(prefix="magumu-approval-") as directory:
        root = Path(directory)
        config = {
            "roles": [
                {
                    "name": "implementer",
                    "system_prompt": "写文件前必须等待授权",
                    "tools": ["fs.patch"],
                    "write": True,
                    "confirm_write": True,
                }
            ],
            "providers": [],
        }
        config["providers"] = [
            {
                "name": "local",
                "adapter": "openai-chat-completions",
                "endpoint": f"http://127.0.0.1:{server.server_port}/v1/chat/completions",
                "models": [
                    {
                        "name": "test",
                        "model": "test",
                        "context_length": 32768,
                        "max_output_tokens": 4096,
                        "output_limit": 4096,
                    }
                ],
                "api_key_env": None,
            }
        ]
        if mode == "config_deny":
            config["permissions"] = [
                {"id": "config-deny", "tool": "fs.patch", "effect": "deny"}
            ]
        path = root / "config.json"
        path.write_text(json.dumps(config))
        journal = root / "journal.jsonl"
        master, slave = pty.openpty()
        original = termios.tcgetattr(slave)
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 30, 110, 0, 0))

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
                directory,
                "--journal",
                str(journal),
                "--config",
                str(path),
            ],
            stdin=slave,
            stdout=slave,
            stderr=slave,
            preexec_fn=setup,
            env={
                **os.environ,
                "TERM": "xterm-256color",
                "XDG_CONFIG_HOME": str(root / "config-home"),
                "XDG_STATE_HOME": str(root / "state"),
                "XDG_CACHE_HOME": str(root / "cache"),
            },
        )
        output = bytearray()

        def snapshot():
            """读取末条可解析Journal记录，不要求正在追加的尾部完整。"""
            if not journal.exists():
                return {}
            for line in reversed(journal.read_bytes().splitlines()):
                try:
                    return json.loads(line)
                except json.JSONDecodeError:
                    pass
            return {}

        def until(check):
            """在8秒预算内持续抽取真实PTY，失败保留末段输出。"""
            deadline = time.monotonic() + 8
            while time.monotonic() < deadline:
                ready, _, _ = select.select([master], [], [], 0.03)
                if ready:
                    output.extend(os.read(master, 65536))
                if check():
                    return
                assert process.poll() is None, output[-2000:]
            raise AssertionError(output[-3000:])

        try:
            until(lambda: b"MAGUMU" in output)
            if mode == "config_deny":
                os.write(master, b"/yolo on --workspace\r")
                until(lambda: snapshot().get("approval", {})
                      .get("workspace", {}).get("yolo") is True)
            if mode in ("permission", "deny"):
                rules = [{"id": "pty-rule", "tool": "fs.patch",
                          "effect": "deny" if mode == "deny" else "allow"}]
                command = "/permission set " + json.dumps(rules) + "\r"
                os.write(master, command.encode())
                until(lambda: any(
                    settings.get("permissions") for settings in snapshot()
                    .get("approval", {}).get("agents", {}).values()
                ))
                if mode in ("permission", "deny"):
                    os.write(master, b"/yolo on --workspace\r")
                    until(lambda: snapshot().get("approval", {})
                          .get("workspace", {}).get("yolo") is True)
            if mode == "yolo":
                os.write(master, b"/yolo on --workspace\r")
                until(
                    lambda: snapshot()
                    .get("approval", {})
                    .get("workspace", {})
                    .get("yolo")
                    is True
                )
            elif mode == "regex":
                os.write(master, b'/approve add fs.patch "path":"proof\\.txt"\r')
                until(
                    lambda: any(
                        settings.get("rules")
                        for settings in snapshot()
                        .get("approval", {})
                        .get("agents", {})
                        .values()
                    )
                )
            os.write(master, b"write proof\r")
            if mode in ("manual", "wake", "deny_wake"):
                until(
                    lambda: any(
                        t["state"] == "AwaitingInput"
                        for t in snapshot().get("turns", {}).values()
                    )
                )
                assert not (
                    root / "proof.txt"
                ).exists(), "write happened before approval"
                if mode == "deny_wake":
                    os.write(master, b'/permission set [{"id":"pty-deny","tool":"fs.patch","effect":"deny"}]\r')
                elif mode == "wake":
                    os.write(master, b"/yolo on\r")
                else:
                    os.write(master, b"\x1b3")  # Alt+3：收件箱
                    until(lambda: b"INBOX" in output and b"proof.txt" in output)
                    # 固定业务窗口切换保持输入焦点；显式回答精确请求身份。
                    pending = [
                        request for request in snapshot()["interactions"].values()
                        if request["answer"] is None and not request["expired"]
                    ]
                    assert len(pending) == 1
                    command = f'/answer {pending[0]["id"]} allow\r'
                    os.write(master, command.encode())
            until(
                lambda: any(
                    t["state"] == "Completed"
                    for t in snapshot().get("turns", {}).values()
                )
            )
            if mode in ("deny", "deny_wake", "config_deny"):
                assert not (root / "proof.txt").exists()
                error = snapshot()["tools"][0]["error"]
                assert error["kind"] == "PermissionRejected", error
                assert error["detail"]["kind"] == "FieldRule", error
                if mode == "config_deny":
                    assert error["detail"]["source"] == "user", error
                assert any(a["decision"] == "deny" and a["rule"]
                           for a in snapshot()["approval"]["audit"])
                os.write(master, b"\x04")
                process.wait(timeout=8)
                assert process.returncode == 0
                assert termios.tcgetattr(slave) == original
                print(f"PTY PASS: {mode} typed denial -> no file effect")
                server.shutdown()
                server.server_close()
                thread.join(timeout=2)
                return
            assert (root / "proof.txt").read_text() == "approved content"
            if mode in ("manual", "wake"):
                assert (
                    next(iter(snapshot()["interactions"].values()))["answer"] == "allow"
                )
            else:
                assert not snapshot()[
                    "interactions"
                ], "automatic approval should not ask"
            assert snapshot()["tools"][0]["state"] == "completed"
            if mode != "manual":
                assert snapshot()["tools"][0]["approval"]["kind"] == (
                    "Rule" if mode == "regex" else
                    "Policy" if mode == "permission" else "Yolo"
                )
            os.write(master, b"\x04")
            process.wait(timeout=8)
            assert process.returncode == 0
            assert termios.tcgetattr(slave) == original
            print(
                f"PTY PASS: local HTTP model -> {mode} approval -> actual file write -> model continuation"
            )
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
