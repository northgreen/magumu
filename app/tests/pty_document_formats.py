#!/usr/bin/env python3
"""2026：安装后的固定宿主通过真实PTY调用各格式技能并捕获本地HTTP。"""

import argparse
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

import pyte

FORMATS = (
    "md",
    "markdown",
    "mdown",
    "mkdn",
    "org",
    "textile",
    "rdoc",
    "creole",
    "wiki",
    "mediawiki",
    "rst",
    "asciidoc",
    "adoc",
    "asc",
    "pod",
)


def document(extension, index):
    """按各格式原生头声明元数据，正文与参数作为字面数据。"""
    fields = {
        "name": f"format-{index}",
        "description": f"FORMAT_METADATA_{index}",
        "disable-model-invocation": str(index % 2 == 1).lower(),
    }
    header = []
    for key, value in fields.items():
        if extension in FORMATS[:4]:
            line = f"{key}: {value}"
        elif extension == "org":
            line = f"#+{key}: {value}"
        elif extension == "textile":
            line = f"p({key}). {value}"
        elif extension == "rdoc":
            line = f"{key}:: {value}"
        elif extension == "creole":
            line = f"<<{key} {value}>>"
        elif extension in ("wiki", "mediawiki"):
            line = f"<!-- {key}: {value} -->"
        elif extension == "pod":
            line = f"=for {key} {value}\n"
        else:
            line = f":{key}: {value}"
        header.append(line)
    if extension in FORMATS[:4]:
        header = ["---", *header, "---"]
    elif extension == "pod":
        header.append("=cut")
    body = (
        f"FORMAT_BODY_{index} {chr(0x4E00 + index)} éλ "
        "@secret.txt ${value}\n"
    )
    return "\n".join(header) + "\n\n" + body, body


def exercise(binary):
    """以可见回复、实际请求、终端标志和冻结映像回收共同验收。"""
    requests = []

    class Model(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_POST(self):
            requests.append(
                json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            )
            content = f"FORMAT_REPLY_{len(requests)}"
            response = (
                "data: "
                + json.dumps(
                    {
                        "choices": [
                            {
                                "delta": {"content": content},
                                "finish_reason": "stop",
                            }
                        ],
                    }
                )
                + "\n\ndata: [DONE]\n\n"
            )
            data = response.encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

    server = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        with tempfile.TemporaryDirectory(prefix="formats-pty-") as temporary:
            root = Path(temporary)
            project = root / "project"
            (project / ".git").mkdir(parents=True)
            global_root = root / "config/magumu"
            bodies = []
            for index, extension in enumerate(FORMATS):
                path = global_root / f"skills/{index}/SKILL.{extension}"
                path.parent.mkdir(parents=True)
                text, body = document(extension, index)
                path.write_text(text, encoding="utf-8")
                bodies.append(body)
            (global_root / "AGENTS.org").write_text(
                "#+TITLE: 全局\n\nORG_INSTRUCTION_RAW\n", encoding="utf-8"
            )
            (project / "AGENTS.rst").write_text(
                "PROJECT_RST_RAW\n===============\n", encoding="utf-8"
            )
            (project / "secret.txt").write_text("SECRET_SHOULD_STAY_ON_DISK")
            config = {
                "documents": {"optional_formats": True},
                "roles": [{"name": "reader", "system_prompt": "ROLE_FORMATS"}],
                "providers": [
                    {
                        "name": "local",
                        "adapter": "openai-chat-completions",
                        "endpoint": (
                            f"http://127.0.0.1:{server.server_port}"
                            "/v1/chat/completions"
                        ),
                        "models": [
                            {
                                "name": "test",
                                "model": "test",
                                "context_length": 32768,
                                "max_output_tokens": 1024,
                            }
                        ],
                        "api_key_env": None,
                    }
                ],
            }
            config_path = root / "config.json"
            config_path.write_text(json.dumps(config))
            native_tmp = root / "native-tmp"
            native_tmp.mkdir()
            environment = {
                "PATH": os.defpath,
                "HOME": str(root / "home"),
                "XDG_CONFIG_HOME": str(root / "config"),
                "XDG_STATE_HOME": str(root / "state"),
                "XDG_CACHE_HOME": str(root / "cache"),
                "TMPDIR": str(native_tmp),
                "TERM": "xterm-256color",
                "LANG": "C.UTF-8",
            }
            master, slave = pty.openpty()
            original = termios.tcgetattr(slave)
            size = struct.pack("HHHH", 45, 160, 0, 0)
            fcntl.ioctl(slave, termios.TIOCSWINSZ, size)
            screen = pyte.Screen(160, 45)
            stream = pyte.ByteStream(screen)

            def child():
                os.setsid()
                fcntl.ioctl(0, termios.TIOCSCTTY, 0)

            process = subprocess.Popen(
                [
                    str(binary),
                    "--config",
                    str(config_path),
                    "--workspace",
                    str(project),
                    "--trust-project",
                    "--memory",
                    "--no-log",
                ],
                stdin=slave,
                stdout=slave,
                stderr=slave,
                env=environment,
                preexec_fn=child,
            )

            def visible():
                return "\n".join(
                    "".join(
                        screen.buffer[y][x].data for x in range(screen.columns)
                    )
                    for y in range(screen.lines)
                )

            def pump(seconds=0.05):
                deadline = time.monotonic() + seconds
                while time.monotonic() < deadline:
                    if select.select([master], [], [], 0.02)[0]:
                        try:
                            stream.feed(os.read(master, 65536))
                        except OSError:
                            pass

            def wait(predicate, label):
                deadline = time.monotonic() + 20
                while time.monotonic() < deadline:
                    pump()
                    if predicate():
                        return
                    assert process.poll() is None, (label, visible())
                raise AssertionError((label, visible(), len(requests)))

            def submit(text):
                os.write(master, b"\x1b")
                pump(0.15)
                os.write(master, b"\x17i")
                pump(0.15)
                os.write(master, ("\x1b[200~" + text + "\x1b[201~").encode())
                pump(0.2)
                os.write(master, b"\r")

            try:
                wait(lambda: "reader" in visible().lower(), "startup")
                assert requests == []
                for index, extension in enumerate(FORMATS):
                    command = (
                        f"/skill use format-{index} -- @literal  λ"
                        if index % 2 == 0
                        else f"/skill:format-{index} @literal  λ"
                    )
                    submit(command)
                    wait(
                        lambda: len(requests) == index + 1,
                        extension + " HTTP",
                    )
                    wait(
                        lambda: f"FORMAT_REPLY_{index + 1}" in visible(),
                        extension + " visible reply",
                    )
                    request = requests[index]
                    system = request["messages"][0]["content"]
                    assert "#+TITLE: 全局\n\nORG_INSTRUCTION_RAW\n" in system
                    assert "PROJECT_RST_RAW\n===============\n" in system
                    for number in range(len(FORMATS)):
                        assert (f"FORMAT_METADATA_{number} |" in system) == (
                            number % 2 == 0
                        )
                        assert f"FORMAT_BODY_{number}" not in system
                    messages = request["messages"]
                    assert any(
                        message["role"] == "user"
                        and bodies[index] in message.get("content", "")
                        and "@literal  λ" in message["content"]
                        for message in messages
                    )
                    assert (
                        "SECRET_SHOULD_STAY_ON_DISK" not in json.dumps(request)
                    )
                    print(
                        f"PTY {extension}: raw skill text + HTTP + reply passed"
                    )
                    pump(0.2)
                os.write(master, b"\x04")
                wait(lambda: process.poll() is not None, "exit")
                assert process.returncode == 0
                assert termios.tcgetattr(slave) == original
                assert not list(native_tmp.iterdir()), "冻结映像尚未回收"
            finally:
                if process.poll() is None:
                    os.killpg(process.pid, signal.SIGTERM)
                    process.wait(timeout=10)
                os.close(master)
                os.close(slave)
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=5)
    assert len(requests) == len(FORMATS)
    print("fixed installed Reader PTY: 15 formats, 15 HTTP, clean shutdown")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    exercise(parser.parse_args().binary.resolve())
