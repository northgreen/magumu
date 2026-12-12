#!/usr/bin/env python3
"""真实 PTY 验证全部 Provider 缺凭据时仍可交互和查看停用原因。"""

import fcntl
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
from journal_snapshot import read_snapshot
import pty
import select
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
VARIABLE = "MAGUMU_TEST_PTY_MISSING_PROVIDER_2026"


def run_case(value):
    with tempfile.TemporaryDirectory(prefix="provider-pty-") as temporary:
        root = Path(temporary)
        config = root / "config.json"
        config.write_text(
            json.dumps(
                {
                    "roles": [
                        {"name": "reader", "system_prompt": "只回复文本", "tools": []}
                    ],
                    "providers": [
                        {
                            "name": "disabled",
                            "adapter": "openai-chat-completions",
                            "endpoint": "http://127.0.0.1:9/unused",
                            "api_key_env": VARIABLE,
                            "models": [{"model": "model", "context_length": 32768}],
                        }
                    ],
                    "default_model": "disabled/model",
                }
            )
        )
        journal = root / "journal.jsonl"
        master, slave = pty.openpty()
        original = termios.tcgetattr(slave)
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 150, 0, 0))
        environment = isolated_environment(root)
        environment.pop(VARIABLE, None)
        if value is not None:
            environment[VARIABLE] = value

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
                str(config),
                "--journal",
                str(journal),
                "--workspace",
                str(root),
                "--no-log",
            ],
            stdin=slave,
            stdout=slave,
            stderr=slave,
            env=environment,
            preexec_fn=setup,
        )
        output = bytearray()
        screen = pyte.Screen(150, 40)
        stream = pyte.ByteStream(screen)

        def visible():
            return "\n".join(
                "".join(screen.buffer[y][x].data for x in range(screen.columns))
                for y in range(screen.lines)
            )

        def until(condition, timeout=12):
            deadline = time.monotonic() + timeout
            while time.monotonic() < deadline:
                ready, _, _ = select.select([master], [], [], 0.03)
                if ready:
                    chunk = os.read(master, 65536)
                    output.extend(chunk)
                    stream.feed(chunk)
                if condition():
                    return
                assert process.poll() is None, output[-3000:]
            raise AssertionError(visible())

        def paste(text):
            os.write(master, b"\x1b[200~" + text.encode() + b"\x1b[201~\r")

        try:
            until(lambda: b"MAGUMU" in output)
            paste("/provider reload disabled")
            until(lambda: "当前实例仍可用" in visible())
            paste("/provider list")
            until(lambda: "disabled/model" in visible())
            assert "disabled/model" in visible()
            # 装配保留惰性来源；首次发送明确报告Credential，保持可交互。
            os.write(master, b"\x1b")
            paste("无模型任务验证")
            failure = "MissingEnvironment" if value is None else "InvalidValue"
            until(lambda: failure in visible())
            os.write(master, b"\x04")
            until(lambda: process.poll() is not None)
            assert process.wait(timeout=5) == 0
            snapshot = read_snapshot(journal)
            assert snapshot["turns"]
            assert not snapshot["tasks"]
            for turn in snapshot["turns"].values():
                assert turn["state"] == "Failed", turn
                assert turn["error"] == {
                    "kind": "Credential", "detail": failure
                }, turn["error"]
            assert termios.tcgetattr(slave) == original
        finally:
            if process.poll() is None:
                process.kill()
                process.wait(timeout=5)
            os.close(master)
            os.close(slave)


def main():
    for value in [None, "", " \t "]:
        run_case(value)
    secret_selection_case()
    print("provider PTY: typed lazy credentials; terminal restored")
    print("provider headless: missing source; explicit HTTP; secret absent")


def isolated_environment(root):
    return dict(
        os.environ,
        TERM="xterm-256color",
        HOME=str(root),
        XDG_CONFIG_HOME=str(root / "config-home"),
        XDG_STATE_HOME=str(root / "state"),
        XDG_CACHE_HOME=str(root / "cache"),
    )


def secret_selection_case():
    secret = "provider-headless-secret-sentinel-2026"
    requests = []

    class Model(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_POST(self):
            request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            requests.append(request)
            assert self.headers.get("Authorization") == "Bearer " + secret
            body = (
                'data: {"choices":[{"delta":{"content":"provider accepted"}}]}\n\n'
                'data: {"choices":[{"delta":{},"finish_reason":"stop"}]}\n\n'
                "data: [DONE]\n\n"
            ).encode()
            self.send_response(200)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    server = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    worker = threading.Thread(target=server.serve_forever, daemon=True)
    worker.start()
    try:
        with tempfile.TemporaryDirectory(prefix="provider-secret-") as temporary:
            root = Path(temporary)
            config = {
                "roles": [{"name": "reader", "system_prompt": "只回复文本", "tools": []}],
                "default_model": "disabled/model",
                "providers": [],
            }
            for name, variable in [
                ("disabled", VARIABLE),
                ("available", "MAGUMU_TEST_PTY_VALID_CREDENTIAL_2026"),
            ]:
                config["providers"].append({
                    "name": name,
                    "adapter": "openai-chat-completions",
                    "api_key_env": variable,
                    "endpoint": f"http://127.0.0.1:{server.server_port}/chat",
                    "models": [{"model": name, "name": "model", "context_length": 32768}],
                })
            path = root / "config.json"
            path.write_text(json.dumps(config))
            environment = isolated_environment(root)
            environment.pop(VARIABLE, None)
            environment["MAGUMU_TEST_PTY_VALID_CREDENTIAL_2026"] = secret
            result = subprocess.run([
                os.environ.get(
                    "MAGUMU_BIN", str(COMMON.parent / "target/debug/magumu")
                ),
                "--config", str(path), "--journal", str(root / "journal.jsonl"),
                "--workspace", str(root), "--log-dir", str(root / "logs"),
                "--headless", "--prompt", "probe",
            ], env=environment, capture_output=True, timeout=20)
            assert secret.encode() not in result.stdout + result.stderr
            assert result.returncode != 0
            failure = json.loads(result.stdout)
            assert failure["error"] == {
                "kind": "Credential", "detail": "MissingEnvironment"
            }, failure
            assert requests == [], "缺凭据不得隐式改投其他Provider"
            result = subprocess.run([
                os.environ.get(
                    "MAGUMU_BIN", str(COMMON.parent / "target/debug/magumu")
                ),
                "--config", str(path),
                "--journal", str(root / "selected.jsonl"),
                "--workspace", str(root),
                "--log-dir", str(root / "logs-selected"),
                "--headless", "--model", "available/model", "--prompt", "probe",
            ], env=environment, capture_output=True, timeout=20)
            assert secret.encode() not in result.stdout + result.stderr
            assert result.returncode == 0, (result.stdout, result.stderr)
            assert len(requests) == 1, len(requests)
            assert requests[0]["model"] == "available"
            for file in root.rglob("*"):
                if file.is_file():
                    assert secret.encode() not in file.read_bytes(), file
    finally:
        server.shutdown()
        server.server_close()
        worker.join(timeout=3)


if __name__ == "__main__":
    main()
