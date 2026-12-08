#!/usr/bin/env python3
"""隔离Wayland/X11与真实PTY：图片草稿、删除、取消、共享窗口、发送及恢复"""

import base64
import fcntl
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import pty
import re
import pyte
import select
import struct
import subprocess
import tempfile
import termios
import threading
import time
import zlib

ROOT = Path(__file__).resolve().parents[3]
COMMON = Path(subprocess.check_output([
    "git", "-C", str(ROOT), "rev-parse",
    "--path-format=absolute", "--git-common-dir",
], text=True).strip())
BINARY = Path(
    os.environ.get("MAGUMU_TEST_BINARY", COMMON.parent / "target/debug/magumu")
)


def png():
    """固定2×2静态PNG，不依赖用户文件或图像软件"""

    def chunk(kind, data):
        return (
            struct.pack(">I", len(data))
            + kind
            + data
            + struct.pack(">I", zlib.crc32(kind + data))
        )

    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", 2, 2, 8, 2, 0, 0, 0))
        + chunk(
            b"IDAT",
            zlib.compress(b"\0" + b"\x01\x02\x03" * 2 + b"\0" + b"\x01\x02\x03" * 2),
        )
        + chunk(b"IEND", b"")
    )


class Model(BaseHTTPRequestHandler):
    """只接受包含真实图片字节的Responses请求"""

    calls = 0
    failures = []
    read_image = os.environ.get("MAGUMU_IMAGE_READ") == "1"

    def log_message(self, *args):
        pass

    def do_POST(self):
        try:
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            assert body["store"] is False
            images = [
                part
                for item in body["input"]
                for part in item.get("content", [])
                if part.get("type") == "input_image"
            ]
            assert len(images) == 1
            assert base64.b64decode(images[0]["image_url"].split(",", 1)[1]) == png()
            if Model.read_image and Model.calls == 1:
                result = next(item for item in body["input"]
                    if item.get("type") == "function_call_output")
                part = next(part for part in result["output"]
                    if part.get("type") == "input_image")
                assert base64.b64decode(part["image_url"].split(",", 1)[1]) == png()
            Model.calls += 1
            event = {
                "type": "response.completed",
                "response": {
                    "status": "completed",
                    "output": [
                        {
                            "type": "message",
                            "id": "msg_pty",
                            "role": "assistant",
                            "status": "completed",
                            "content": [
                                {
                                    "type": "output_text",
                                    "text": "PTY_IMAGE_ACCEPTED",
                                    "annotations": [],
                                }
                            ],
                        }
                    ],
                },
            }
            if Model.read_image and Model.calls == 1:
                event["response"]["output"] = [{
                    "type": "function_call", "id": "fc_read", "call_id": "read",
                    "name": "t_66732e72656164", "status": "completed",
                    "arguments": json.dumps({"path": "image.dat"}),
                }]
            data = ("data: " + json.dumps(event) + "\r\n\r\n").encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)
        except Exception as error:
            Model.failures.append(repr(error))
            self.send_error(500)


class Terminal:
    """每次应用进程拥有独立PTY，校验关闭后的termios"""

    def __init__(self, root, config, journal):
        self.master, self.slave = pty.openpty()
        self.original = termios.tcgetattr(self.slave)
        fcntl.ioctl(self.slave, termios.TIOCSWINSZ, struct.pack("HHHH", 35, 120, 0, 0))

        def setup():
            os.setsid()
            fcntl.ioctl(0, termios.TIOCSCTTY, 0)

        self.process = subprocess.Popen(
            [
                str(BINARY),
                "--restrict-project",
                "--config",
                str(config),
                "--journal",
                str(journal),
                "--workspace",
                str(root),
                "--log-dir",
                str(root / "logs"),
            ],
            stdin=self.slave,
            stdout=self.slave,
            stderr=self.slave,
            preexec_fn=setup,
            env={
                **os.environ,
                "TERM": "xterm-256color",
                "XDG_STATE_HOME": str(root / "state"),
            },
        )
        self.screen = pyte.Screen(120, 35)
        self.stream = pyte.ByteStream(self.screen)
        self.output = bytearray()
        self.graphics_pending = b""

    def feed(self, data):
        """图形APC单独收集；VT文本解释器只接收文字控制流"""
        data = self.graphics_pending + data
        self.graphics_pending = b""
        clean = bytearray()
        while data:
            start = data.find(b"\x1b_")
            if start < 0:
                if data.endswith(b"\x1b"):
                    self.graphics_pending = b"\x1b"
                    data = data[:-1]
                clean.extend(data)
                break
            clean.extend(data[:start])
            end = data.find(b"\x1b\\", start)
            if end < 0:
                self.graphics_pending = data[start:]
                break
            data = data[end + 2:]
        self.stream.feed(bytes(clean))

    def visible(self):
        return "\n".join(
            "".join(self.screen.buffer[y][x].data for x in range(self.screen.columns))
            for y in range(self.screen.lines)
        )

    def wait(self, check, label):
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline:
            ready, _, _ = select.select([self.master], [], [], 0.03)
            if ready:
                data = os.read(self.master, 65536)
                self.output.extend(data)
                self.feed(data)
            if check():
                return
            assert self.process.poll() is None, (label, self.output[-2000:])
        raise AssertionError((label, self.visible(), Model.failures))

    def send(self, data):
        os.write(self.master, data)

    def close(self):
        self.send(b"\x04")
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline:
            ready, _, _ = select.select([self.master], [], [], 0.03)
            if ready:
                data = os.read(self.master, 65536)
                self.output.extend(data)
                self.feed(data)
            if self.process.poll() is not None:
                break
        self.process.wait(timeout=1)
        assert self.process.returncode == 0
        assert termios.tcgetattr(self.slave) == self.original
        os.close(self.master)
        os.close(self.slave)


def snapshot(path):
    """只读取已完成JSONL记录"""
    if path.exists():
        for line in reversed(path.read_bytes().splitlines()):
            try:
                return json.loads(line)
            except json.JSONDecodeError:
                pass
    return {}


def main():
    """必须由调用方先建立隔离显示服务，禁止覆盖用户剪贴板"""
    backend = os.environ["MAGUMU_ISOLATED_CLIPBOARD"]
    assert backend in ("wayland", "x11")
    command = (
        ["wl-copy", "--foreground", "--type", "image/png"]
        if backend == "wayland"
        else ["xclip", "-selection", "clipboard", "-t", "image/png", "-i", "-quiet"]
    )
    owner = subprocess.Popen(
        command,
        stdin=subprocess.PIPE,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    owner.stdin.write(png())
    owner.stdin.close()
    server = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    terminal = None
    try:
        with tempfile.TemporaryDirectory(prefix="magumu-images-pty-") as directory:
            root = Path(directory)
            (root / "image.dat").write_bytes(png())
            config = root / "config.json"
            config.write_text(
                json.dumps(
                    {
                        # 界面标题断言固定英文；工具原文与图片描述保持中文。
                        "localization": {"language": "en-US"},
                        "images": {"protocol": os.environ.get(
                            "MAGUMU_IMAGE_PROTOCOL", "disabled")},
                        "roles": [
                            {
                                "name": "reader",
                                "system_prompt": "只回复文字",
                                "tools": ["fs.read"] if Model.read_image else [],
                            }
                        ],
                        "providers": [
                            {
                                "name": "local",
                                "adapter": "openai-responses",
                                "endpoint": f"http://127.0.0.1:{server.server_port}/responses",
                                "models": [
                                    {
                                        "name": "vision",
                                        "model": "vision",
                                        "context_length": 64000,
                                        "max_output_tokens": 1024,
                                        "input_modalities": ["text", "image"],
                                    }
                                ],
                            }
                        ],
                    }
                )
            )
            journal = root / "journal.jsonl"
            terminal = Terminal(root, config, journal)
            terminal.wait(lambda: b"MAGUMU" in terminal.output, "启动")
            terminal.send(b"\x1bv")
            terminal.wait(lambda: "[附件1" in terminal.visible(), "图片草稿")
            if os.environ.get("MAGUMU_IMAGE_PROTOCOL") == "kitty":
                terminal.wait(lambda: re.search(
                    rb"\x1b_G[^\x1b]*\x1b\\", terminal.output), "Kitty传输")
                commands = re.findall(rb"\x1b_G([^\x1b]*)\x1b\\", terminal.output)
                payload = b"".join(part.split(b";", 1)[1]
                    for part in commands if b";" in part and b"a=d" not in part)
                decoded = base64.b64decode(payload)
                assert decoded == bytes([1, 2, 3, 255]) * 4, (
                    len(decoded), commands, decoded[:32])
            assert Model.calls == 0
            latency = []
            typed = "MAGUMU_KEY_SAMPLE_"
            terminal.send(typed.encode())
            terminal.wait(lambda: typed in terminal.visible(), "输入采样前缀")
            for char in "IMAGE_INPUT_LATENCY":
                typed += char
                started = time.monotonic()
                terminal.send(char.encode())
                terminal.wait(lambda: typed in terminal.visible(), "图片显示时键入")
                latency.append((time.monotonic() - started) * 1000)
            latency.sort()
            print("图片键入延迟ms median/p95/max", os.environ.get("MAGUMU_IMAGE_PROTOCOL"),
                round(latency[len(latency)//2], 2),
                round(latency[int((len(latency)-1)*0.95)], 2), round(latency[-1], 2))
            terminal.send(b"\x03")
            terminal.wait(lambda: "[附件1" not in terminal.visible(), "清空输入采样")
            terminal.send(b"\x1bv")
            terminal.wait(lambda: "[附件1" in terminal.visible(), "恢复附件草稿")
            terminal.send(b"\x1b\x7f")
            terminal.wait(lambda: "[附件1" not in terminal.visible(), "删除附件")
            terminal.send(b"\x1bv")
            terminal.wait(lambda: "[附件1" in terminal.visible(), "再次粘贴")
            terminal.send(b"\x03")
            terminal.wait(lambda: "[附件1" not in terminal.visible(), "取消草稿")
            terminal.send(b"\x1bv")
            terminal.wait(lambda: "[附件1" in terminal.visible(), "提交前草稿")
            terminal.send(b"\x17v")
            terminal.wait(lambda: terminal.visible().count("[附件1") >= 2, "共享窗口")
            terminal.send(b"PTY_IMAGE_SEND\r")
            expected_calls = 2 if Model.read_image else 1
            terminal.wait(lambda: Model.calls == expected_calls, "真实模型图片请求")
            terminal.wait(
                lambda: any(
                    task["state"] == "Completed"
                    for task in snapshot(journal).get("turns", {}).values()
                ),
                "正常完成",
            )
            terminal.wait(lambda: "PTY_IMAGE_ACCEPTED" in terminal.visible(), "正文")
            if Model.read_image:
                terminal.send(b"\x1b[15~")
                terminal.wait(lambda: "TOOL DETAILS" in terminal.visible(), "read详情")
                terminal.wait(lambda: "图片 2×2" in terminal.visible(), "read图片描述")
                if os.environ.get("MAGUMU_IMAGE_PROTOCOL") == "kitty":
                    terminal.wait(lambda: "\U0010eeee" in terminal.visible(), "read详情图片占位")
            terminal.close()
            if os.environ.get("MAGUMU_IMAGE_PROTOCOL") == "kitty":
                assert b"a=d,d=I,i=" in terminal.output, "退出须释放本进程图像"
            terminal = None
            saved = snapshot(journal)
            usage = next(
                record["context_usage"]
                for run in saved["runs"].values()
                for record in run["requests"]
            )
            assert sum(part["tokens"] for part in usage["segments"]) == usage["input"]
            assert (
                next(
                    part["tokens"]
                    for part in usage["segments"]
                    if part["part"] == "Image"
                )
                > 0
            )
            assert any(
                message.get("blocks")
                for session in saved["sessions"].values()
                for message in session["messages"]
                if message["role"] == "user"
            )
            assert "base64" not in journal.read_text()
            if Model.read_image:
                refs = [part["image"] for session in saved["sessions"].values()
                    for message in session["messages"]
                    for part in message.get("blocks", []) if part.get("type") == "image"]
                assert len(refs) >= 2
                assert len({image["digest"] for image in refs}) == 1
            terminal = Terminal(root, config, journal)
            terminal.wait(
                lambda: "PTY_IMAGE_ACCEPTED" in terminal.visible(), "历史恢复"
            )
            assert Model.calls == expected_calls, "恢复不能自动重放模型或工具"
            terminal.close()
            terminal = None
            assert not Model.failures, Model.failures
            print("PTY图片草稿/删除/取消/共享窗口/发送/恢复通过", backend)
    finally:
        if terminal is not None:
            terminal.process.kill()
            terminal.process.wait()
            os.close(terminal.master)
            os.close(terminal.slave)
        owner.terminate()
        owner.wait()
        server.shutdown()
        server.server_close()
        thread.join()


if __name__ == "__main__":
    main()
