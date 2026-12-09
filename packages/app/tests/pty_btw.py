#!/usr/bin/env python3
"""2026真实终端回归：BTW关闭取消清理、重开为空与临时内容零持久化。"""

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
import select
import socket
from pathlib import Path
import subprocess
import tempfile
import threading

from fixtures.semantic_pty_support import Terminal

ROOT = Path(__file__).resolve().parents[3]
COMMON = Path(
    subprocess.check_output(
        [
            "git",
            "-C",
            str(ROOT),
            "rev-parse",
            "--path-format=absolute",
            "--git-common-dir",
        ],
        text=True,
    ).strip()
)
BINARY = Path(os.environ.get("MAGUMU_BIN", COMMON.parent / "target/debug/magumu"))


def scenario(root):
    """窗口以VT标题和内容确认，模型次数与Journal共同确认提交。"""
    requests = []
    stopped = threading.Event()

    class Handler(BaseHTTPRequestHandler):
        def do_POST(self):
            request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            requests.append(request)
            if len(requests) == 2:
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Connection", "close")
                self.end_headers()
                frame = {"choices": [{"delta": {"content": "BTW_ACTIVE_2026"}}]}
                self.wfile.write(f"data: {json.dumps(frame)}\n\n".encode())
                self.wfile.flush()
                readable, _, _ = select.select([self.connection], [], [], 15)
                if readable and self.connection.recv(1, socket.MSG_PEEK) == b"":
                    stopped.set()
                return
            frames = [
                {"choices": [{"delta": {"content": "BTW_PTY_ANSWER_2026"}}]},
                {"choices": [{"delta": {}, "finish_reason": "stop"}]},
            ]
            body = (
                "".join(f"data: {json.dumps(frame)}\n\n" for frame in frames)
                + "data: [DONE]\n\n"
            ).encode()
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *_):
            pass

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    worker = threading.Thread(target=server.serve_forever)
    worker.start()
    project = root / "project"
    project.mkdir()
    config = {
        "default_model": "local/model",
        "roles": [{"name": "fixture", "system_prompt": "PTY BTW", "tools": []}],
        "providers": [
            {
                "name": "local",
                "adapter": "openai-chat-completions",
                "endpoint": f"http://127.0.0.1:{server.server_port}/v1/chat/completions",
                "models": [{"model": "model", "context_length": 131072}],
            }
        ],
    }
    terminal = Terminal(root, project, BINARY, config)
    try:
        terminal.until(
            lambda: terminal.snapshot() and terminal.snapshot()["agents"],
            "等待主会话创建",
        )
        terminal.wait_text("[edit]")
        # 尾空格进入参数态，Enter直接提交裸命令。
        terminal.submit("/btw ")
        terminal.wait_text("BTW")
        assert requests == [], "仅打开窗口应保持零模型请求"
        terminal.submit("/btw Explain this session")
        terminal.wait_text("BTW_PTY_ANSWER_2026")
        assert len(requests) == 1
        snapshot = terminal.snapshot()
        agent = next(iter(snapshot["agents"].values()))
        assert snapshot["sessions"][str(agent["session"])]["messages"] == []
        # 按真实VT格点击回答，避免窗口遍历顺序把焦点交给侧栏。
        for y in range(terminal.screen.lines):
            row = "".join(
                terminal.screen.buffer[y][x].data or " "
                for x in range(terminal.screen.columns)
            )
            if "BTW_PTY_ANSWER_2026" in row:
                x = row.index("BTW_PTY_ANSWER_2026")
                terminal.send(
                    f"\x1b[<0;{x + 1};{y + 1}M"
                    f"\x1b[<0;{x + 1};{y + 1}m"
                )
                break
        else:
            raise AssertionError(("支线回答定位失败", terminal.visible()))
        # 全局关闭右侧Window，支线结束后Journal只含主会话。
        terminal.send("\x17c")
        terminal.until(
            lambda: "BTW_PTY_ANSWER_2026" not in terminal.visible(),
            "等待支线Window关闭",
        )
        closed = terminal.snapshot()
        assert closed["subagents"] == {}
        assert closed["runs"] == {}
        terminal.send("\x17i")
        terminal.submit("/btw ")
        terminal.wait_text("使用 /btw")
        assert "BTW_PTY_ANSWER_2026" not in terminal.visible()
        assert len(requests) == 1, "裸命令重开保持零新增模型请求"
        reopened = terminal.snapshot()
        assert reopened["subagents"] == {}
        assert reopened["runs"] == {}
        assert reopened["sessions"][str(agent["session"])]["messages"] == []
        terminal.submit("/btw Keep streaming until closed")
        terminal.wait_text("BTW_ACTIVE_2026")
        for y in range(terminal.screen.lines):
            row = "".join(
                terminal.screen.buffer[y][x].data or " "
                for x in range(terminal.screen.columns)
            )
            if "BTW_ACTIVE_2026" in row:
                x = row.index("BTW_ACTIVE_2026")
                terminal.send(
                    f"\x1b[<0;{x + 1};{y + 1}M"
                    f"\x1b[<0;{x + 1};{y + 1}m"
                )
                break
        else:
            raise AssertionError(("流式支线定位失败", terminal.visible()))
        terminal.send("\x17c")
        terminal.until(stopped.is_set, "等待关闭取消本地SSE连接")
        terminal.send("\x17i")
        terminal.submit("/btw ")
        terminal.wait_text("使用 /btw")
        assert "BTW_ACTIVE_2026" not in terminal.visible()
        assert len(requests) == 2
        terminal.close()
        for line in terminal.journal.read_bytes().splitlines():
            record = json.loads(line)
            assert record["subagents"] == {}
            assert record["runs"] == {}
            assert all(
                session["messages"] == []
                for session in record["sessions"].values()
            )
        print("PTY PASS: idle/active close, SSE cancelled, reopen empty, parent only")
    finally:
        terminal.dispose()
        server.shutdown()
        server.server_close()
        worker.join(timeout=3)


def main():
    with tempfile.TemporaryDirectory(prefix="magumu-btw-pty-") as temporary:
        scenario(Path(temporary))


if __name__ == "__main__":
    main()
