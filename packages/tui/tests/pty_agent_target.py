#!/usr/bin/env python3
"""2026真实PTY回归：Agent切换同步默认输入、草稿和发送身份。

MAGUMU_BIN=/absolute/path/magumu python3 packages/tui/tests/pty_agent_target.py
"""

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import sys
import tempfile
import threading

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "packages/app/tests/fixtures"))
from semantic_pty_support import Terminal

ALT_DOWN = "\x1b[1;3B"
ALT_UP = "\x1b[1;3A"
DRAFT_A = "TARGET_BUILDER_DRAFT_2026"
DRAFT_B = "TARGET_PEER_DRAFT_2026"
SAVED_A = "TARGET_BUILDER_SAVED_2026"
SAVED_B = "TARGET_PEER_SAVED_2026"
PEER = "TargetPeer"


def source_body(content):
    """去除传输投影的单行来源标记，比较原始用户正文。"""
    head, separator, body = content.partition("\n")
    if separator and head.startswith("[source session="):
        assert head.endswith("]"), content
        return body
    return content


def last_user(request):
    """读取实际请求中的最后用户正文，跳过运行时上下文投影。"""
    messages = [
        message
        for message in request["messages"]
        if message["role"] == "user"
        and not message["content"].startswith(
            (
                "Runtime context (",
                "<session-history>",
                "<session-history-since>",
            )
        )
    ]
    assert messages, request
    return source_body(messages[-1]["content"])


class Model(BaseHTTPRequestHandler):
    """每个真实回环请求返回一条包含用户原文的助手回复。"""

    def log_message(self, *_args):
        pass

    def do_POST(self):
        length = int(self.headers["Content-Length"])
        request = json.loads(self.rfile.read(length))
        self.server.requests.append(request)
        response = {
            "choices": [
                {
                    "delta": {
                        "content": "REPLY_" + last_user(request),
                    }
                }
            ]
        }
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        self.wfile.write(
            ("data: " + json.dumps(response) + "\n\ndata: [DONE]\n\n").encode()
        )
        self.wfile.flush()


def config(port):
    """私有配置仅启用无工具角色与本地回环模型。"""
    return {
        "roles": [
            {"name": role, "system_prompt": "PTY target fixture", "tools": []}
            for role in ("implementer", "reviewer")
        ],
        "providers": [
            {
                "name": "local",
                "adapter": "openai-chat-completions",
                "endpoint": f"http://127.0.0.1:{port}/generate",
                "models": [
                    {
                        "name": "target",
                        "model": "fixture",
                        "context_length": 32768,
                    }
                ],
            }
        ],
    }


def cells(terminal):
    """保留真实VT单元格坐标，使宽字旁的鼠标命中保持准确。"""
    return [
        "".join(
            terminal.screen.buffer[y][x].data or " "
            for x in range(terminal.screen.columns)
        )
        for y in range(terminal.screen.lines)
    ]


def click(terminal, point):
    """把从零开始的单元格坐标转换为真实SGR鼠标按下和释放。"""
    x, y = point
    terminal.send(f"\x1b[<0;{x + 1};{y + 1}M\x1b[<0;{x + 1};{y + 1}m")


def sidebar_point(terminal, name):
    """从左侧目录定位已经呈现的Agent行。"""
    for y, line in enumerate(cells(terminal)):
        x = line[:32].find(name)
        if x >= 0:
            return x, y
    return None


def select_directory(terminal, name, key=""):
    """等待目录行可见，再以鼠标或方向键选择Agent。"""
    terminal.until(
        lambda: sidebar_point(terminal, name) is not None,
        f"directory Agent {name} rendered",
    )
    click(terminal, sidebar_point(terminal, name))
    if key:
        terminal.send(key)


def default_target(terminal, name, draft, input_point, conversation_point):
    """点击原窗口检查会话、输入身份和草稿，沿用真实鼠标命中。"""
    click(terminal, conversation_point)
    terminal.wait_text(f"[browse] {name}")
    # 原底部输入位置是回归触发点；保持最初记录的物理坐标。
    click(terminal, input_point)
    terminal.wait_text(f"[edit] {name}")
    terminal.until(
        lambda: draft in "\n".join(cells(terminal)[-10:]),
        f"{name} draft in the original bottom input",
    )


def verify_submission(terminal, server, agent, text, previous):
    """逐项对应屏幕发送者、Journal执行身份与HTTP用户正文。"""
    terminal.send("\r")
    terminal.wait_text("REPLY_" + text)
    terminal.completed(previous + 1)
    saved = terminal.snapshot()
    assert len(server.requests) == previous + 1, server.requests
    assert last_user(server.requests[-1]) == text, server.requests[-1]
    assert not server.requests[-1].get("tools"), server.requests[-1]
    run = max(saved["runs"].values(), key=lambda item: int(item["id"]))
    turn = saved["turns"][str(run["task"])]
    assert run["agent"] == agent["id"] and run["error"] is None, run
    assert turn["assigned"] == agent["id"], turn
    assert turn["session"] == agent["session"], turn
    assert turn["attempts"] == [run["id"]], turn
    assert turn["state"] == "Completed", turn
    assert saved["agents"][str(agent["id"])]["session"] == agent["session"]
    history = saved["sessions"][str(agent["session"])]["messages"]
    users = [item["content"] for item in history if item["role"] == "user"]
    assert users[-1] == text, history
    assert sum(text == item for item in users) == 1, history
    replies = [item for item in history if item["role"] == "assistant"]
    assert replies[-1]["run"] == run["id"], replies[-1]
    assert replies[-1]["content"] == "REPLY_" + text, replies[-1]
    assert saved["tasks"] == {} and not saved["tools"], saved


def prepare_drafts(terminal):
    """真实按键创建两个Agent，分别保留编辑草稿。"""
    terminal.wait_text("MAGUMU")
    terminal.until(
        lambda: bool((terminal.snapshot() or {}).get("agents")),
        "initial Agent committed",
    )
    (first,) = terminal.snapshot()["agents"].values()
    terminal.wait_text(f"[edit] {first['name']}")
    terminal.submit(f"/agent {PEER} reviewer local/target")
    terminal.until(
        lambda: len(terminal.snapshot()["agents"]) == 2,
        "second Agent committed",
    )
    terminal.until(
        lambda: sidebar_point(terminal, PEER) is not None,
        "second Agent rendered before Alt+Down",
    )
    (second,) = (
        agent
        for agent in terminal.snapshot()["agents"].values()
        if agent["id"] != first["id"]
    )
    terminal.send(ALT_DOWN)
    terminal.wait_text(f"[edit] {PEER}")
    terminal.send(DRAFT_B)
    terminal.wait_text(DRAFT_B)
    terminal.send(ALT_UP)
    terminal.wait_text(f"[edit] {first['name']}")
    terminal.send(DRAFT_A)
    terminal.wait_text(DRAFT_A)
    assert DRAFT_B not in terminal.visible(), terminal.visible()
    return first, second


def directory_round(terminal, server, first, second, points):
    """鼠标和目录方向键切换后，原底部输入随目标Agent同步。"""
    select_directory(terminal, PEER)
    default_target(terminal, PEER, DRAFT_B, *points)
    verify_submission(terminal, server, second, DRAFT_B, 0)
    terminal.send(SAVED_B)
    terminal.wait_text(SAVED_B)
    select_directory(terminal, first["name"])
    default_target(terminal, first["name"], DRAFT_A, *points)
    verify_submission(terminal, server, first, DRAFT_A, 1)
    terminal.send(SAVED_A)
    terminal.wait_text(SAVED_A)
    select_directory(terminal, first["name"], "\x1b[B")
    default_target(terminal, PEER, SAVED_B, *points)
    select_directory(terminal, PEER, "\x1b[A")
    default_target(terminal, first["name"], SAVED_A, *points)


def alt_round(terminal, server, first, second, points):
    """默认编辑区Alt导航同步主会话，同时保留各Agent草稿。"""
    terminal.send(ALT_DOWN)
    default_target(terminal, PEER, SAVED_B, *points)
    terminal.send(ALT_UP)
    default_target(terminal, first["name"], SAVED_A, *points)
    terminal.send(ALT_DOWN)
    default_target(terminal, PEER, SAVED_B, *points)
    verify_submission(terminal, server, second, SAVED_B, 2)
    # 从主会话反向切换，再点击最初的底部输入位置发送。
    click(terminal, points[1])
    terminal.wait_text(f"[browse] {PEER}")
    terminal.send(ALT_UP)
    default_target(terminal, first["name"], SAVED_A, *points)
    verify_submission(terminal, server, first, SAVED_A, 3)


def split_round(terminal, first, points):
    """默认窗口切换Agent时，额外分屏保持自己的Agent和草稿。"""
    terminal.send("SPLIT_BUILDER_2026")
    terminal.wait_text("SPLIT_BUILDER_2026")
    terminal.send("\x17v")
    # 新增右侧编辑区持有焦点；Alt导航只切换该分屏的Agent。
    terminal.send(ALT_DOWN)
    terminal.wait_text(f"[edit] {PEER}")
    terminal.send("SPLIT_PEER_2026")
    terminal.wait_text("SPLIT_PEER_2026")
    original = (terminal.screen.columns // 3, points[0][1])
    extra = (terminal.screen.columns - 8, points[0][1])
    drafts = {first["name"]: "SPLIT_BUILDER_2026", PEER: "SPLIT_PEER_2026"}
    for name in (first["name"], PEER, first["name"]):
        select_directory(terminal, name)
        default_target(terminal, name, drafts[name], original, points[1])
        click(terminal, extra)
        terminal.wait_text(f"[edit] {PEER}")
        right = "\n".join(
            line[terminal.screen.columns // 2:]
            for line in cells(terminal)[-10:]
        )
        assert "SPLIT_PEER_2026" in right, terminal.visible()


def exercise(terminal, server):
    """双向发送始终点击原默认窗口坐标，校验完整发送链。"""
    first, second = prepare_drafts(terminal)
    points = (
        (terminal.screen.columns // 2, terminal.screen.lines - 4),
        (terminal.screen.columns // 2, 10),
    )
    directory_round(terminal, server, first, second, points)
    alt_round(terminal, server, first, second, points)
    split_round(terminal, first, points)
    assert [last_user(request) for request in server.requests] == [
        DRAFT_B,
        DRAFT_A,
        SAVED_B,
        SAVED_A,
    ], server.requests
    terminal.close()


def run(binary):
    """回收真实PTY和模型线程，并自动清理全部临时目录。"""
    assert binary.is_file(), f"Build magumu first or set MAGUMU_BIN: {binary}"
    server = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    server.requests = []
    server.daemon_threads = True
    worker = threading.Thread(target=server.serve_forever, daemon=True)
    worker.start()
    try:
        with tempfile.TemporaryDirectory(prefix="magumu-agent-target-") as tmp:
            root = Path(tmp)
            project = root / "project"
            project.mkdir()
            settings = config(server.server_port)
            terminal = Terminal(root, project, binary, settings)
            try:
                exercise(terminal, server)
            finally:
                terminal.dispose()
    finally:
        server.shutdown()
        server.server_close()
        worker.join(timeout=3)
    print("PTY PASS: directory, Alt arrows, drafts, Journal/HTTP, split editor")


if __name__ == "__main__":
    binary = Path(os.environ.get("MAGUMU_BIN", ROOT / "target/debug/magumu"))
    run(binary.resolve())
