#!/usr/bin/env python3
"""2026角色检视PTY：继承、声明、来源、目录下钻与零HTTP。"""

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import time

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
BINARY = Path(
    os.environ.get("MAGUMU_PTY_BINARY")
    or os.environ.get("MAGUMU_TEST_BINARY")
    or str(COMMON.parent / "target/debug/magumu")
).resolve()
PARENT = "inspect-parent"
CHILD = "inspect-child"
REPLACE = "inspect-replace"
PARENT_PROMPT = "PTY_PARENT_PROMPT_2026"
REPLACE_PROMPT = "PTY_REPLACE_PROMPT_2026"


def configuration(origin):
    """仅声明回环模型；保持默认knowledge配置完整。"""
    return {
        "roles": [
            {
                "name": PARENT,
                "system_prompt": PARENT_PROMPT,
                "tools": ["fs.patch"],
                "capabilities": ["user.inspect"],
                "write": True,
                "execute": True,
                "confirm_write": False,
            },
            {
                "name": CHILD,
                "extends": PARENT,
                "mode": "merge",
                "tools": [],
                "write": False,
                "execute": False,
                "disabled_tools": ["fs.patch"],
            },
            {
                "name": REPLACE,
                "extends": PARENT,
                "mode": "replace",
                "system_prompt": REPLACE_PROMPT,
                "tools": ["ctx_memory"],
            },
        ],
        "capabilities": [
            {
                "name": "user.inspect",
                "description": "PTY角色检查组",
                "members": [{"kind": "tool", "name": "fs.read"}],
            }
        ],
        "providers": [
            {
                "name": "local",
                "adapter": "openai-chat-completions",
                "endpoint": origin + "/chat",
                "api_key_env": "MAGUMU_SEMANTIC_FIXTURE_KEY",
                "models": [
                    {
                        "name": "chat",
                        "model": "inspect-roles-local",
                        "context_length": 65536,
                        "max_output_tokens": 1024,
                    }
                ],
            }
        ],
    }


class Inspection:
    """输入全部经过PTY；只以当前VT画面确认导航。"""

    def __init__(self, terminal, requests):
        self.terminal = terminal
        self.requests = requests

    def settle(self, seconds=0.15):
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            self.terminal.pump()

    def opened(self, command, mode):
        self.terminal.submit(command)
        self.terminal.wait_text("INSPECT ROLES")
        self.terminal.wait_text(f"· {mode} ·")
        assert not self.requests, self.requests

    def closed(self):
        self.terminal.until(
            lambda: (
                "INSPECT ROLES" not in self.terminal.visible()
                and "[buffers]" not in self.terminal.visible()
            ),
            "Esc恢复原输入窗口",
        )

    def search(self, query, previous=""):
        self.terminal.send("\x7f" * len(previous) + query)
        self.terminal.wait_text(f"搜索: {query}")

    def seek(self, text):
        # 列表页滚轮用于条目选择；用全局翻页动作阅读长声明正文。
        # Esc保留链接选择；先选回正文项，避免列表持续跟随末尾链接。
        self.terminal.send("\x1b[A" * 20)
        self.settle()
        for _ in range(12):
            self.terminal.send("\x1b[5~")
            self.settle(0.12)
        for _ in range(80):
            if text in self.terminal.visible():
                return
            self.terminal.send("\x1b[6~")
            self.settle(0.12)
        raise AssertionError((text, self.terminal.visible()))

    def role(self, name):
        self.search(name)
        self.terminal.wait_text(f"角色 {name}")
        # 摘要包含继承链；按真实选中标题定位，避免打开同名祖先的引用项。
        marker = f"▸ 角色 {name} ·"
        for _ in range(len(self.terminal.snapshot()["roles"]) + 2):
            self.settle()
            if marker in self.terminal.visible():
                break
            self.terminal.send("\x1b[B")
        self.terminal.wait_text(marker)
        self.terminal.send("\r")
        self.seek(f"目标角色 {name}")
        for heading in ("一、继承链", "二、本层声明", "三、最终生效值"):
            self.seek(heading)

    def finish_role(self, query):
        self.terminal.send("\x1b")
        self.terminal.wait_text(f"搜索: {query}")
        self.terminal.send("\x1b")
        self.closed()

    def linked(self, query, previous=""):
        self.search(query, previous)
        # 详情首项保留完整声明；下一个可选项为搜索后的真实链接。
        self.terminal.send("\x1b[B\r")
        self.settle()


def assert_unchanged(before, after):
    for field in ("roles", "agents", "runs", "tasks", "capability_grants"):
        assert field in before and field in after, field
        assert before[field] == after[field], (
            field,
            before[field],
            after[field],
        )


def exercise(terminal, requests):
    terminal.wait_text("Builder")
    terminal.submit(f"/agent Inspector {CHILD} local/chat")
    terminal.wait_text("Inspector")
    terminal.until(
        lambda: (
            terminal.snapshot() is not None
            and any(
                agent["name"] == "Inspector"
                for agent in terminal.snapshot()["agents"].values()
            )
        ),
        "Inspector已创建",
    )
    before = terminal.snapshot()
    inspector = next(
        agent
        for agent in before["agents"].values()
        if agent["name"] == "Inspector"
    )
    assert inspector["role"] == CHILD, inspector
    # Journal可先于UI发布；等目标进入侧栏后再切换焦点窗口的Agent。
    terminal.wait_text(f"{inspector['id']} {inspector['name']}")
    terminal.send("\x1b[1;3B")
    terminal.wait_text(f"[edit] {inspector['name']}")
    roles = before["roles"]
    assert roles[CHILD]["tools"] == [], roles[CHILD]
    assert roles[CHILD]["write"] is False, roles[CHILD]
    assert roles[PARENT]["write"] is True, roles[PARENT]
    assert roles[REPLACE]["capabilities"] == [], roles[REPLACE]
    view = Inspection(terminal, requests)
    evidence = []

    view.opened("/inspect roles", "current")
    terminal.wait_text(f"角色 {CHILD} · merge · 当前")
    assert f"角色 {PARENT} ·" not in terminal.visible()
    assert "角色 Object · builtin · 内置根" not in terminal.visible()
    view.role(CHILD)
    for text in (
        f"Object → {PARENT} → {CHILD}",
        "tools = 显式 []",
        "write = 显式 false",
        "capabilities = 缺省（未填写）",
        PARENT_PROMPT,
        "字段 / 工具 / 组 / Rule.id 来源",
        "清空 (clear)",
        "停用 (disable)",
    ):
        view.seek(text)
    evidence.append("default-current-merge-empty-false-inherited-sources")

    view.linked("Object")
    view.seek("目标角色 Object")
    view.seek("parent=无（内置根）")
    view.seek("协作完成任务，使用工具核验上下文与执行结果。")
    view.seek("agent.send")
    view.seek("三、最终生效值")
    terminal.send("\x1b")
    terminal.wait_text("搜索: Object")
    view.seek(f"目标角色 {CHILD}")
    view.finish_role(CHILD)
    evidence.append("current-ancestor-object-real-prompt-tools-escape")

    view.opened("/inspect roles current", "current")
    terminal.wait_text(f"角色 {CHILD} · merge · 当前")
    terminal.send("\x1b")
    view.closed()
    evidence.append("explicit-current")

    view.opened("/inspect roles all", "all")
    terminal.wait_text("角色 Object · builtin · 内置根")
    terminal.wait_text(f"角色 {CHILD} · merge · 当前")
    terminal.wait_text(f"角色 {REPLACE}")
    view.role(REPLACE)
    for text in (
        "mode=replace",
        "blank 空白默认值",
        REPLACE_PROMPT,
        '"capabilities": []',
        '"execute": false',
        "replace_default",
    ):
        view.seek(text)
    view.finish_role(REPLACE)
    evidence.append("all-search-replace-blank-defaults")

    view.opened("/inspect roles all", "all")
    view.role(PARENT)
    view.seek("write = 显式 true")
    view.linked("fs.patch")
    view.seek(f"目标角色 {PARENT} · 工具目录 Agent {inspector['id']} · all")
    view.seek("目录中的 enabled/selected/权限仅描述该 Agent")
    view.seek("enabled=false")
    view.seek("input schema")
    view.seek("output schema")
    terminal.send("\x1b")
    terminal.wait_text("搜索: fs.patch")
    evidence.append("other-role-tool-spec-current-agent-enabled-independent")

    view.linked("user.inspect", previous="fs.patch")
    view.seek(f"目标角色 {PARENT} · 工具目录 Agent {inspector['id']} · all")
    view.seek("组 user.inspect")
    terminal.send("\x1b[B\r")
    view.seek(f"目标角色 {PARENT} · 工具目录 Agent {inspector['id']} · all")
    view.seek("工具 fs.read")
    view.seek("input schema")
    view.seek("NotEvaluated")
    terminal.send("\x1b")
    view.seek("组 user.inspect")
    terminal.send("\x1b")
    terminal.wait_text("搜索: user.inspect")
    view.finish_role(PARENT)
    evidence.append("role-group-member-schema-layered-escape")

    assert_unchanged(before, terminal.snapshot())
    assert not requests, requests
    terminal.close()
    assert_unchanged(before, terminal.snapshot())
    assert not requests, requests
    evidence.append("roles-agents-runs-grants-unchanged-zero-http-restored")
    return evidence


def main():
    requests = []

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_POST(self):
            requests.append(("POST", self.path))
            self.send_error(503, "role inspection must remain read only")

        def do_GET(self):
            requests.append(("GET", self.path))
            self.send_error(503, "role inspection uses registered declarations")

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    worker = threading.Thread(target=server.serve_forever, daemon=True)
    worker.start()
    try:
        with tempfile.TemporaryDirectory(prefix="magumu-inspect-roles-") as tmp:
            root = Path(tmp)
            project = root / "project"
            project.mkdir()
            origin = f"http://127.0.0.1:{server.server_port}"
            terminal = Terminal(root, project, BINARY, configuration(origin))
            try:
                evidence = exercise(terminal, requests)
            finally:
                terminal.dispose()
    finally:
        server.shutdown()
        server.server_close()
        worker.join(timeout=5)
    print(
        json.dumps(
            {"passed": evidence, "http_requests": requests},
            ensure_ascii=False,
        )
    )


if __name__ == "__main__":
    main()
