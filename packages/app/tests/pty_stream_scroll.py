#!/usr/bin/env python3
"""持续SSE正文期间真实鼠标滚动，验证历史锚点与回到底部后的完整正文"""

import fcntl
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import pty
import pyte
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


def main():
    """本地持续SSE验证长历史锚点和滚动，保留原预算并回收进程/服务器。"""
    code = os.environ.get("MAGUMU_PTY_CODE") == "1"
    lines = int(os.environ.get("MAGUMU_PTY_LINES", "800"))
    if not 800 <= lines <= 50_000:
        raise ValueError("MAGUMU_PTY_LINES需在800..50000之间")
    tail = f"STREAM_LINE_{lines - 1:04}"
    code_bytes = (
        sum(
            len(f'let STREAM_LINE_{i:04} = "中文历史";\n'.encode())
            for i in range(lines)
        )
        if code
        else 0
    )
    resume = threading.Event()
    half = threading.Event()
    finish = threading.Event()

    class Model(BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: object) -> None:
            pass

        def do_POST(self):
            self.rfile.read(int(self.headers["Content-Length"]))
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()

            def emit(text):
                self.wfile.write(
                    (
                        "data: "
                        + json.dumps({"choices": [{"delta": {"content": text}}]})
                        + "\n\n"
                    ).encode()
                )
                self.wfile.flush()

            try:
                if code:
                    emit("```rust\n")
                # 长历史分成合法SSE帧，不通过放大生产1MiB单帧上限绕过协议。
                for start in range(0, lines, 800):
                    chunk = range(start, min(start + 800, lines))
                    if code:
                        emit(
                            "".join(
                                f'let STREAM_LINE_{i:04} = "中文历史";\n' for i in chunk
                            )
                        )
                    else:
                        emit("".join(f"STREAM_LINE_{i:04} 中文历史\n" for i in chunk))
                assert resume.wait(60 if lines > 800 else 12)
                for i in range(25):
                    emit(f"LIVE_DELTA_{i:03}\n")
                    time.sleep(0.04)
                half.set()
                assert finish.wait(60 if lines > 800 else 12)
                emit(("```\n" if code else "") + "STREAM_FINAL_COMPLETE")
                self.wfile.write(b"data: [DONE]\n\n")
                self.wfile.flush()
            except (BrokenPipeError, ConnectionResetError):
                pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    server.daemon_threads = True
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        with tempfile.TemporaryDirectory(prefix="magumu-stream-scroll-") as directory:
            root = Path(directory)
            config = {
                "roles": [
                    {
                        "name": "reviewer",
                        "system_prompt": "stream test",
                        "tools": [],
                    }
                ],
                "providers": [
                    {
                        "name": "local",
                        "adapter": "openai-chat-completions",
                        "endpoint": f"http://127.0.0.1:{server.server_port}/v1/chat/completions",
                        "api_key_env": None,
                        "models": [
                            {
                                "name": "test",
                                "model": "test",
                                "context_length": 65536,
                                "max_output_tokens": 8192,
                                "output_limit": 4096,
                            }
                        ],
                    }
                ],
            }
            path = root / "config.json"
            path.write_text(json.dumps(config))
            journal = root / "history.jsonl"
            master, slave = pty.openpty()
            original = termios.tcgetattr(slave)
            fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 35, 120, 0, 0))

            def setup():
                os.setsid()
                fcntl.ioctl(0, termios.TIOCSCTTY, 0)

            process = subprocess.Popen(
                [
                    os.environ.get(
                        "MAGUMU_BIN", str(COMMON.parent / "target/debug/magumu")
                    ),
                    "--config",
                    str(path),
                    "--workspace",
                    directory,
                    "--trust-project",
                    "--journal",
                    str(journal),
                    "--log-dir",
                    str(root / "logs"),
                ],
                stdin=slave,
                stdout=slave,
                stderr=slave,
                preexec_fn=setup,
                env={
                    **os.environ,
                    "TERM": "xterm-256color",
                    "HOME": str(root / "home"),
                    "XDG_CONFIG_HOME": str(root / "config"),
                    "XDG_STATE_HOME": str(root / "state"),
                    "XDG_CACHE_HOME": str(root / "cache"),
                },
            )
            screen = pyte.Screen(120, 35)
            stream = pyte.ByteStream(screen)

            def visible():
                return "\n".join(display())

            def display():
                # pyte的display对宽字后的空stub做单字符索引，分批PTY更新时会
                # 抛IndexError；按真实屏幕列读取，保留空stub及全部原有断言。
                return [
                    "".join(screen.buffer[y][x].data for x in range(screen.columns))
                    for y in range(screen.lines)
                ]

            def pump():
                ready, _, _ = select.select([master], [], [], 0.02)
                if ready:
                    stream.feed(os.read(master, 65536))

            def until(check):
                deadline = time.monotonic() + (30 if lines > 800 else 10)
                while time.monotonic() < deadline:
                    pump()
                    if check():
                        return
                    assert process.poll() is None, visible()
                raise AssertionError(visible())

            def anchors():
                return [
                    line.split("STREAM_LINE_", 1)[1].split()[0]
                    for line in display()
                    if "STREAM_LINE_" in line
                ]

            def journal_snapshot():
                # VT可先显示最终Delta；Journal的大快照可能仍在追加。
                # 只读以换行提交的完整记录，仍等待最终正文实际落盘。
                committed = journal.read_bytes().rsplit(b"\n", 1)[0]
                return json.loads(committed.splitlines()[-1])

            try:
                until(lambda: "[edit] Builder" in visible()
                      and "项目：仅本次信任" in visible())
                os.write(master, b"stream output\r")
                until(lambda: tail in visible())
                if code:
                    highlighted = any(
                        row[column].fg == "cba6f7"
                        for row in screen.buffer.values()
                        for column in range(screen.columns - 16)
                        if "".join(row[column + offset].data for offset in range(16))
                        == "let STREAM_LINE_"
                    )
                    # 只检查正文关键字，状态栏System分段也使用Mocha mauve。
                    if code_bytes <= 65_536:
                        assert (
                            highlighted
                        ), "预算内代码关键字应有Mocha Tree-sitter语义着色"
                    else:
                        assert (
                            not highlighted
                        ), "超64KiB代码块应保留全文并按明确预算降级着色"
                        print(f"PTY CODE syntax=plain bytes={code_bytes} budget=65536")
                bottom = anchors()
                for _ in range(30):
                    os.write(master, b"\x1b[<65;60;12M")
                    pump()
                    assert anchors() == bottom, "底部继续滚动不能先越界再回弹"
                for _ in range(12):
                    os.write(master, b"\x1b[<64;60;12M")
                    pump()
                until(
                    lambda: bool(anchors())
                    and anchors()[-1] != tail.removeprefix("STREAM_LINE_")
                )
                # 12次滚轮各三行；等真实目标到位再冻结阅读锚点。
                # 动画中间帧仍在移动，不能用固定0.3秒误认为终态。
                expected = max(0, int(bottom[0]) - 36)
                until(lambda: bool(anchors()) and int(anchors()[0]) == expected)
                before = anchors()
                resume.set()
                if code:
                    started = time.monotonic()
                    # 测单个真实按键到输入窗口显示，避免把批量字符吞吐误当成单键延迟
                    os.write(master, "響".encode())
                    until(lambda: any("響" in line for line in display()[-6:]))
                    print(
                        f"PTY CODE input_to_screen_ms={(time.monotonic()-started)*1000:.1f}"
                    )
                until(half.is_set)
                deadline = time.monotonic() + 0.3
                while time.monotonic() < deadline:
                    pump()
                assert anchors() == before, (before, anchors(), visible())
                finish.set()
                for _ in range(80):
                    os.write(master, b"\x1b[<65;60;12M")
                    pump()
                until(lambda: "STREAM_FINAL_COMPLETE" in visible())
                until(
                    lambda: any(
                        run["text"].endswith("STREAM_FINAL_COMPLETE")
                        for run in journal_snapshot()["runs"].values()
                    )
                )
                state = journal_snapshot()
                reply = next(iter(state["runs"].values()))["text"]
                assert all(f"LIVE_DELTA_{i:03}" in reply for i in range(25))
                assert "STREAM_LINE_0000" in reply and reply.endswith(
                    "STREAM_FINAL_COMPLETE"
                )
                assert reply.count("STREAM_LINE_") == lines, "原文不能因显示预算而截断"
                os.write(master, b"\x04")
                process.wait(timeout=8)
                pump()
                diagnostics = root / "logs/diagnostic.jsonl"
                assert process.returncode == 0, (
                    process.returncode,
                    visible(),
                    (diagnostics.read_text()[-20000:] if diagnostics.exists() else ""),
                )
                assert termios.tcgetattr(slave) == original
                print(
                    f"PTY PASS: {lines} lines continuous SSE -> mouse scroll keeps historical anchor -> all deltas and final text intact -> terminal restored"
                )
            finally:
                resume.set()
                finish.set()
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
