#!/usr/bin/env python3
"""2026工具检视真实PTY：搜索、分组下钻、Schema、Esc与零模型请求。"""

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
COMMON = Path(subprocess.check_output([
    "git", "-C", str(ROOT), "rev-parse",
    "--path-format=absolute", "--git-common-dir",
], text=True).strip())
BINARY = Path(
    os.environ.get("MAGUMU_PTY_BINARY")
    or os.environ.get("MAGUMU_TEST_BINARY")
    or str(COMMON.parent / "target/debug/magumu")
).resolve()


def configuration(origin):
    """本地静态模型目录仅用于启动，检视全过程应保持零HTTP。"""
    return {
        "roles": [{
            "name": "inspector", "system_prompt": "只读目录验收",
            "tools": ["ctx_memory"], "capabilities": ["user.inspect"],
            "write": False, "execute": False, "manage": False,
        }],
        "capabilities": [{
            "name": "user.inspect", "description": "PTY检查组",
            "members": [{"kind": "tool", "name": "fs.read"}],
        }],
        "providers": [{
            "name": "local", "adapter": "openai-chat-completions",
            "endpoint": origin + "/chat",
            "api_key_env": "MAGUMU_SEMANTIC_FIXTURE_KEY",
            "models": [{
                "name": "chat", "model": "inspect-local",
                "context_length": 65536, "max_output_tokens": 1024,
            }],
        }],
    }


def main():
    """复用物理PTY与隔离HOME夹具，只将观测结果写至stdout。"""
    requests = []

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_POST(self):
            requests.append(self.path)
            self.send_error(503, "inspection must remain read only")

        def do_GET(self):
            requests.append(self.path)
            self.send_error(503, "inspection must use registered tools")

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    worker = threading.Thread(target=server.serve_forever, daemon=True)
    worker.start()
    evidence = []
    try:
        with tempfile.TemporaryDirectory(prefix="magumu-inspect-tools-") as tmp:
            root = Path(tmp)
            project = root / "project"
            project.mkdir()
            origin = f"http://127.0.0.1:{server.server_port}"
            terminal = Terminal(root, project, BINARY, configuration(origin))
            try:
                terminal.wait_text("Builder")
                terminal.submit("/agent Inspector inspector local/chat")
                terminal.wait_text("Inspector")
                terminal.until(lambda: terminal.snapshot() is not None
                               and any(a["name"] == "Inspector" for a in
                                       terminal.snapshot()["agents"].values()),
                               "Inspector已创建")
                before = terminal.snapshot()

                def opened(command, mode):
                    terminal.submit(command)
                    terminal.wait_text("INSPECT TOOLS")
                    terminal.wait_text(f"· {mode} ·")
                    assert not requests, requests

                def closed(label):
                    terminal.until(
                        lambda: "INSPECT TOOLS" not in terminal.visible()
                        and "[buffers]" not in terminal.visible(), label)

                def seek(text):
                    # 下钻后等真实详情页首，滚轮同时结束旧翻页动画。
                    for _ in range(12):
                        terminal.send("\x1b[<64;80;20M" * 12)
                        until = time.monotonic() + 0.1
                        while time.monotonic() < until:
                            terminal.pump()
                        if "参数授权：尚未求值" in terminal.visible():
                            break
                    else:
                        raise AssertionError(("详情页首", terminal.visible()))
                    for _ in range(40):
                        until = time.monotonic() + 0.15
                        while time.monotonic() < until:
                            terminal.pump()
                            if text in terminal.visible():
                                return
                        terminal.send("\x1b[6~")
                    raise AssertionError((text, terminal.visible()))

                opened("/inspect tools", "enabled")
                terminal.send("fs.read")
                terminal.wait_text("搜索: fs.read")
                terminal.send("\r")
                seek("NotEvaluated")
                seek("input schema")
                seek("output schema")
                evidence.append("default-enabled-search-tool-schema")
                terminal.send("\x1b")
                terminal.wait_text("搜索: fs.read")
                terminal.send("\x7f" * len("fs.read") + "user.inspect")
                terminal.wait_text("搜索: user.inspect")
                terminal.send("\r")
                terminal.wait_text("approved=true")
                terminal.send("\x1b[B\r")
                seek("input schema")
                terminal.send("\x1b")
                terminal.wait_text("approved=true")
                terminal.send("\x1b")
                terminal.wait_text("搜索: user.inspect")
                terminal.send("\x1b")
                closed("Esc恢复原输入窗口")
                evidence.append("group-member-drilldown-escape-restoration")

                opened("/inspect tools enabled", "enabled")
                terminal.send("ctx_memory\r")
                seek("input schema")
                terminal.send("\x1b")
                terminal.wait_text("搜索: ctx_memory")
                terminal.send("\x1b")
                closed("独立工具详情返回")
                evidence.append("explicit-enabled-standalone-tool")

                opened("/inspect tools all", "all")
                terminal.send("fs.patch")
                terminal.wait_text("搜索: fs.patch")
                terminal.wait_text("工具 fs.patch · enabled=false")
                terminal.wait_text("enabled=false")
                terminal.send("\r")
                seek("default_policy")
                seek("output schema")
                terminal.send("\x1b")
                terminal.wait_text("搜索: fs.patch")
                terminal.send("\x1b")
                closed("all详情滚动与返回")
                evidence.append("all-disabled-policy-scroll")

                after = terminal.snapshot()
                for field in ("agents", "runs", "tasks", "capability_grants"):
                    assert before.get(field) == after.get(field), field
                assert not requests, requests
                terminal.close()
                evidence.append("zero-http-zero-state-change-terminal-restored")
            finally:
                terminal.dispose()
    finally:
        server.shutdown()
        server.server_close()
        worker.join(timeout=5)
    print(json.dumps({"passed": evidence, "http_requests": requests},
                     ensure_ascii=False))


if __name__ == "__main__":
    main()
