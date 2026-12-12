#!/usr/bin/env python3
"""真实VT验证启动语言、FTL覆盖与运行切换；不允许发送模型请求。"""

import errno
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
import tempfile
import termios
import threading
import time

from journal_snapshot import durable_generation

import pyte

ROOT = Path(__file__).resolve().parents[3]
COMMON = Path(subprocess.check_output([
    "git", "-C", str(ROOT), "rev-parse",
    "--path-format=absolute", "--git-common-dir",
], text=True).strip())
BINARY = Path(os.environ.get(
    "MAGUMU_BIN", COMMON.parent / "target/debug/magumu"
))


class Counter(BaseHTTPRequestHandler):
    """请求数量是独立外部证据，意外生成仍返回明确可观测的成功响应。"""

    def log_message(self, *_args):
        pass

    def do_POST(self):
        self.server.requests += 1
        self.rfile.read(int(self.headers.get("Content-Length", "0")))
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        self.wfile.write(b"data: [DONE]\n\n")


class Terminal:
    """每轮使用独立HOME、Journal和文件描述符，关闭后检查原终端属性。"""

    def __init__(self, directory, endpoint):
        self.directory = Path(directory)
        self.journal = self.directory / "journal.jsonl"
        self.configure(endpoint)
        self.master, self.slave = pty.openpty()
        self.original = termios.tcgetattr(self.slave)
        fcntl.ioctl(self.slave, termios.TIOCSWINSZ, struct.pack("HHHH", 32, 120, 0, 0))
        self.screen = pyte.Screen(120, 32)
        self.stream = pyte.ByteStream(self.screen)
        self.process = self.launch()

    def configure(self, endpoint):
        self.configuration = self.directory / "config.json"
        (self.directory / "english.ftl").write_text(
            "header-counts = { $running } active / { $requests } pending\n"
            "language-selected = Locale selected: { $language }\n",
            encoding="utf-8",
        )
        document = {
            "roles": [{"name": "reviewer", "system_prompt": "原始角色规则", "tools": []}],
            "providers": [
                {
                    "name": "local",
                    "adapter": "openai-chat-completions",
                    "endpoint": endpoint,
                    "models": [
                        {"name": "fixture", "model": "fixture", "context_length": 32768}
                    ],
                }
            ],
            "localization": {
                "language": "en-US",
                "resources": [
                    {"namespace": "ui", "language": "en-US", "path": "english.ftl"}
                ],
            },
        }
        self.configuration.write_text(json.dumps(document), encoding="utf-8")

    def launch(self):
        def setup():
            os.setsid()
            fcntl.ioctl(0, termios.TIOCSCTTY, 0)

        environment = dict(os.environ)
        for key, folder in [
            ("HOME", "home"),
            ("XDG_CONFIG_HOME", "config"),
            ("XDG_STATE_HOME", "state"),
            ("XDG_CACHE_HOME", "cache"),
        ]:
            environment[key] = str(self.directory / folder)
        environment["TERM"] = "xterm-256color"
        return subprocess.Popen(
            [
                str(BINARY),
                "--restrict-project",
                "--config",
                str(self.configuration),
                "--workspace",
                str(self.directory),
                "--journal",
                str(self.journal),
                "--log-dir",
                str(self.directory / "logs"),
            ],
            stdin=self.slave,
            stdout=self.slave,
            stderr=self.slave,
            env=environment,
            preexec_fn=setup,
        )

    def visible(self):
        return "\n".join(
            "".join(self.screen.buffer[y][x].data for x in range(self.screen.columns))
            for y in range(self.screen.lines)
        )

    def pump(self):
        if select.select([self.master], [], [], 0.05)[0]:
            try:
                self.stream.feed(os.read(self.master, 65536))
            except OSError as error:
                if error.errno != errno.EIO:
                    raise

    def until(self, text):
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline:
            self.pump()
            if text in self.visible():
                return
            if self.process.poll() is not None:
                break
        raise AssertionError(f"missing {text!r}\n{self.visible()}")

    def send(self, text):
        os.write(self.master, text.encode())

    def digest(self):
        return durable_generation(self.journal)

    def close(self):
        try:
            if self.process.poll() is None:
                self.send("\x04")
                deadline = time.monotonic() + 10
                while self.process.poll() is None and time.monotonic() < deadline:
                    self.pump()
                self.process.wait(timeout=1)
            assert self.process.returncode == 0, self.visible()
            assert termios.tcgetattr(self.slave) == self.original
        finally:
            if self.process.poll() is None:
                os.killpg(self.process.pid, signal.SIGKILL)
                self.process.wait(timeout=3)
            os.close(self.master)
            os.close(self.slave)


def run():
    server = ThreadingHTTPServer(("127.0.0.1", 0), Counter)
    server.requests = 0
    worker = threading.Thread(target=server.serve_forever, daemon=True)
    worker.start()
    try:
        with tempfile.TemporaryDirectory(prefix="magumu-locale-") as directory:
            terminal = Terminal(
                directory, f"http://127.0.0.1:{server.server_port}/generate"
            )
            try:
                terminal.until("local/fixture")
                terminal.until("0 active / 0 pending")
                before = terminal.digest()
                terminal.send("/language zh-CN\r")
                terminal.until("界面语言：zh-CN")
                terminal.send("/language en-US\r")
                terminal.until("Locale selected: en-US")
                terminal.until("0 active / 0 pending")
                assert terminal.digest() == before, "language switch changed Journal"
                assert server.requests == 0, "language switch generated a model request"
            finally:
                terminal.close()
    finally:
        server.shutdown()
        server.server_close()
        worker.join(timeout=3)
    print("PTY PASS: locale startup/override/switch; zero HTTP; unchanged history")


if __name__ == "__main__":
    run()
