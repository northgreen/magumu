#!/usr/bin/env python3
"""真实终端模型候选命令；零启动HTTP、显式刷新与离线缓存、终端恢复"""

import fcntl
import http.server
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

ROOT = Path(__file__).resolve().parents[3]
COMMON = Path(subprocess.check_output([
    "git", "-C", str(ROOT), "rev-parse",
    "--path-format=absolute", "--git-common-dir",
], text=True).strip())
BINARY = Path(os.environ.get(
    "MAGUMU_BIN", COMMON.parent / "target/debug/magumu"
))


def main():
    """隔离用户配置与缓存，真实处理命令后回收HTTP线程、进程与PTY"""
    calls = []

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            calls.append(self.path)
            assert self.path == "/explicit-models"
            body = json.dumps({"data": [{"id": "org/pty-candidate"}]}).encode()
            self.send_response(200)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_POST(self):
            calls.append("UNEXPECTED_GENERATION")
            self.send_error(500)

        def log_message(self, *_args):
            pass

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        with tempfile.TemporaryDirectory(prefix="magumu-discovery-pty-") as temporary:
            root = Path(temporary)
            config = root / "config.json"
            base = f"http://127.0.0.1:{server.server_port}"
            config.write_text(
                json.dumps(
                    {
                        "roles": [
                            {"name": "reader", "system_prompt": "test", "tools": []}
                        ],
                        "providers": [
                            {
                                "name": "local",
                                "adapter": "openai-chat-completions",
                                "endpoint": base + "/never-generate",
                                "discovery": {"endpoint": base + "/explicit-models"},
                                "models": [
                                    {
                                        "name": "active",
                                        "model": "active",
                                        "context_length": 8192,
                                        "max_output_tokens": 128,
                                    }
                                ],
                            }
                        ],
                    }
                )
            )
            master, slave = pty.openpty()
            original = termios.tcgetattr(slave)
            fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 45, 160, 0, 0))
            screen = pyte.Screen(160, 45)
            stream = pyte.ByteStream(screen)
            environment = {
                "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
                "HOME": str(root / "home"),
                "XDG_CONFIG_HOME": str(root / "config"),
                "XDG_STATE_HOME": str(root / "state"),
                "XDG_CACHE_HOME": str(root / "cache"),
                "TERM": "xterm-256color",
            }

            def child():
                os.setsid()
                fcntl.ioctl(0, termios.TIOCSCTTY, 0)

            process = subprocess.Popen(
                [
                    str(BINARY),
                    "--config",
                    str(config),
                    "--memory",
                    "--workspace",
                    str(root),
                    "--log-dir",
                    str(root / "log"),
                    "--log-level",
                    "debug",
                ],
                stdin=slave,
                stdout=slave,
                stderr=slave,
                env=environment,
                preexec_fn=child,
            )
            log = root / "log/diagnostic.jsonl"

            def visible():
                # pyte.display会索引宽字的空占位；逐真实列读取当前VT，保持屏幕断言。
                return "\n".join(
                    "".join(screen.buffer[y][x].data for x in range(screen.columns))
                    for y in range(screen.lines)
                )

            def pump(seconds=0.1):
                deadline = time.monotonic() + seconds
                while time.monotonic() < deadline:
                    if select.select([master], [], [], 0.03)[0]:
                        try:
                            stream.feed(os.read(master, 65536))
                        except OSError:
                            pass

            def until(marker):
                deadline = time.monotonic() + 12
                while marker not in visible():
                    pump()
                    assert process.poll() is None, (marker, visible())
                    assert time.monotonic() < deadline, (marker, visible())

            def command(text, marker):
                before = log.read_text().count(
                    '"event":"model_discovery_command_started"'
                )
                os.write(master, b"\x1b")
                pump(0.2)
                os.write(master, text.encode())
                pump(0.2)
                os.write(master, b"\r")
                pump(0.3)
                if (
                    log.read_text().count('"event":"model_discovery_command_started"')
                    == before
                ):
                    os.write(master, b"\r")
                until(marker)
                assert (
                    log.read_text().count('"event":"model_discovery_command_started"')
                    > before
                )

            try:
                until("reader")
                assert calls == []
                command("/models list local", "尚无缓存")
                assert calls == []
                command("/models discover local", "org/pty-candidate")
                assert calls == ["/explicit-models"]
                until("待配置")
                command("/models list local", "旧缓存")
                assert calls == ["/explicit-models"]
                assert '"command":"CreateTask"' not in log.read_text()
                os.write(master, b"\x04")
                deadline = time.monotonic() + 10
                while process.poll() is None and time.monotonic() < deadline:
                    pump()
                assert process.poll() == 0, visible()
                assert termios.tcgetattr(slave) == original
                print(
                    "模型发现 PTY：离线列表、显式HTTP、待配置候选、旧缓存、零生成、终端恢复"
                )
            finally:
                if process.poll() is None:
                    os.killpg(process.pid, signal.SIGKILL)
                    process.wait()
                os.close(master)
                os.close(slave)
    finally:
        server.shutdown()
        server.server_close()
        thread.join()


if __name__ == "__main__":
    main()
