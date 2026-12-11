#!/usr/bin/env python3
"""2026 真实终端输入过载回归，使用预先构建的应用。"""

import argparse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import os
from pathlib import Path
import sys
import tempfile
import threading

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "packages/app/tests/fixtures"))
from semantic_pty_support import Terminal


def mouse(code, x=12, y=8, release=False):
    return f"\x1b[<{code};{x};{y}{'m' if release else 'M'}"


def run(binary, any_motion):
    requests = []

    class Model(BaseHTTPRequestHandler):
        def log_message(self, *_args):
            pass

        def do_POST(self):
            requests.append(self.path)
            self.send_error(500, "input regression must create zero runs")

    server = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    worker = threading.Thread(target=server.serve_forever, daemon=True)
    worker.start()
    try:
        with tempfile.TemporaryDirectory(prefix="magumu-input-overload-") as tmp:
            root = Path(tmp)
            project = root / "project"
            project.mkdir()
            config = {
                "providers": [{
                    "name": "local",
                    "adapter": "openai-chat-completions",
                    "endpoint": f"http://127.0.0.1:{server.server_port}/generate",
                    "models": [{"name": "input", "model": "fixture",
                                "context_length": 32768}],
                }],
                "terminal": {
                    "enabled": True,
                    "argv": [sys.executable, "-I", "-c", "pass"],
                },
            }
            if any_motion:
                result = root / "guest-input"
                guest = root / "guest.py"
                guest.write_text(
                    "import os, re, tty\n"
                    "from pathlib import Path\n"
                    "tty.setraw(0)\n"
                    "os.write(1, b'\\x1b[?1003h\\x1b[?1006hANY_MOTION_READY')\n"
                    "data = b''\n"
                    "while True:\n"
                    "    data += os.read(0, 4096)\n"
                    "    moves = re.findall(rb'\\x1b\\[<35;[0-9]+;[0-9]+M', data)\n"
                    "    if len(moves) >= 32:\n"
                    f"        Path({str(result)!r}).write_bytes(b''.join(moves))\n"
                    "        os.write(1, b'ANY_MOTION_OK')\n"
                    "        break\n"
                    "while os.read(0, 4096):\n"
                    "    pass\n",
                    encoding="utf-8",
                )
                config["terminal"] = {
                    "enabled": True,
                    "argv": [sys.executable, "-I", str(guest)],
                }
            terminal = Terminal(root, project, binary, config)
            try:
                terminal.wait_text("MAGUMU")
                terminal.until(
                    lambda: bool((terminal.snapshot() or {}).get("agents")),
                    "default agent",
                )
                if any_motion:
                    terminal.send("\x1bt")
                    terminal.wait_text("ANY_MOTION_READY")
                    row = next(y + 1 for y, line in enumerate(
                        terminal.visible().splitlines()
                    ) if "ANY_MOTION_READY" in line)
                    terminal.send("".join(mouse(35, x, row)
                                          for x in range(12, 44)))
                    terminal.until(result.exists, "guest received all motion")
                    data = result.read_bytes()
                    assert data.count(b"\x1b[<35;") == 32, data
                    terminal.wait_text("ANY_MOTION_OK")
                else:
                    flood = "".join(mouse(35, 8 + i % 20, 8)
                                    for i in range(1536))
                    terminal.send(flood + "MIXED_" + flood + "keys")
                    terminal.wait_text("MIXED_keys")
                    # 点击、拖动、释放和每次滚轮位移保持输入顺序。
                    terminal.send(mouse(0) + mouse(32, 15) + mouse(32, 18)
                                  + mouse(0, 18, release=True)
                                  + mouse(64) * 5 + mouse(65) * 3)
                    # 点击后紧接移动突发，核对尚未完成的焦点路由。
                    terminal.send(mouse(0) + mouse(0, release=True) + flood
                                  + "\x17i" + "\x1b[200~_PASTE\x1b[201~")
                    terminal.wait_text("MIXED_keys_PASTE")
                    terminal.send("\x03")
                    terminal.submit("/messages")
                    terminal.until(
                        lambda: "Messages" in terminal.visible()
                        or "消息" in terminal.visible(),
                        "messages buffer",
                    )
                    screen = terminal.visible()
                    for unexpected in ("输入队列已满", "input.queue",
                                       "input.dispatch", "累计拒绝"):
                        assert unexpected not in screen, screen
                assert not (terminal.snapshot() or {}).get("runs"), (
                    terminal.snapshot()
                )
                assert requests == [], requests
                terminal.close()
                print({"case": "any-motion" if any_motion else "motion-flood",
                       "runs": 0, "requests": 0, "passed": True})
            finally:
                terminal.dispose()
    finally:
        server.shutdown()
        server.server_close()
        worker.join(timeout=2)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", default=os.environ.get("MAGUMU_PTY_BINARY"))
    parser.add_argument("--any-motion", action="store_true")
    args = parser.parse_args()
    if not args.binary:
        parser.error("set MAGUMU_PTY_BINARY or --binary to the built executable")
    run(Path(args.binary).resolve(strict=True), args.any_motion)
