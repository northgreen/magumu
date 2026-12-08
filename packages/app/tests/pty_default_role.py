#!/usr/bin/env python3
"""2026：隔离配置、本地HTTP、真实VT及Journal验证默认角色创建与恢复。"""

import fcntl
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import pty
import select
import shutil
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
REQUESTS = []


class Model(BaseHTTPRequestHandler):
    """仅捕获本地请求，固定返回完整SSE终态。"""

    def log_message(self, *args):
        pass

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        REQUESTS.append(request)
        body = (
            "data: "
            + json.dumps(
                {
                    "choices": [
                        {
                            "delta": {"content": "DEFAULT_ROLE_LOCAL_EVIDENCE"},
                            "finish_reason": None,
                        }
                    ]
                }
            )
            + "\n\ndata: "
            + json.dumps(
                {
                    "choices": [
                        {
                            "delta": {},
                            "finish_reason": "stop",
                        }
                    ]
                }
            )
            + "\n\ndata: [DONE]\n\n"
        ).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def snapshot(path):
    """忽略正在追加的末行，只消费完整检查点。"""
    if path.exists():
        for line in reversed(path.read_bytes().splitlines()):
            try:
                return json.loads(line)
            except json.JSONDecodeError:
                continue
    return {}


def environment(root):
    """显式环境白名单，隔离真实HOME、配置及凭据。"""
    return {
        "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
        "HOME": str(root / "home"),
        "XDG_CONFIG_HOME": str(root / "global"),
        "XDG_STATE_HOME": str(root / "state"),
        "XDG_CACHE_HOME": str(root / "cache"),
        "TERM": "xterm-256color",
    }


def headless(binary, root, config, journal=None):
    args = [
        str(binary),
        "--restrict-project",
        "--workspace",
        str(root),
        "--headless",
        "--prompt",
        "DEFAULT_TASK_DATA",
        "--no-log",
    ]
    args += ["--journal", str(journal)] if journal else ["--memory"]
    result = subprocess.run(
        args, cwd=root, env=environment(root), capture_output=True, timeout=20
    )
    assert result.returncode == 0, result.stderr.decode()


def pty_creation(binary, root, config, journal):
    """验证首次reviewer、明确custom及按默认创建均反映在终端和Journal。"""
    master, slave = pty.openpty()
    original = termios.tcgetattr(slave)
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 150, 0, 0))
    screen = pyte.Screen(150, 40)
    stream = pyte.ByteStream(screen)

    def child():
        os.setsid()
        fcntl.ioctl(0, termios.TIOCSCTTY, 0)

    process = subprocess.Popen(
        [
            str(binary),
            "--restrict-project",
            "--workspace",
            str(root),
            "--journal",
            str(journal),
            "--no-log",
        ],
        stdin=slave,
        stdout=slave,
        stderr=slave,
        cwd=root,
        env=environment(root),
        preexec_fn=child,
    )

    def visible():
        return "\n".join(screen.display)

    def pump():
        if select.select([master], [], [], 0.03)[0]:
            try:
                stream.feed(os.read(master, 65536))
            except OSError:
                pass

    def until(check):
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline:
            pump()
            if check():
                return
            assert process.poll() is None, visible()
        raise AssertionError(visible())

    def agents():
        return snapshot(journal).get("agents", {}).values()

    def submit(text, check):
        os.write(master, b"\x1b[200~" + text.encode() + b"\x1b[201~")
        until(lambda: text in visible())
        os.write(master, b"\r")
        # 完整命令的首次Enter可能只接受候选；观察状态后再确认一次。
        deadline = time.monotonic() + 0.4
        while time.monotonic() < deadline:
            pump()
        if not check():
            os.write(master, b"\r")
        until(check)

    try:
        until(lambda: "Builder" in visible() and len(list(agents())) == 1)
        assert next(iter(agents()))["role"] == "reviewer"
        submit("PTY_DEFAULT_ROLE_REQUEST", lambda: len(REQUESTS) == 5)
        until(lambda: "DEFAULT_ROLE_LOCAL_EVIDENCE" in visible())
        assert "# 只读审查者" in REQUESTS[-1]["messages"][0]["content"]
        submit(
            "/agent Explicit custom",
            lambda: any(
                a["name"] == "Explicit" and a["role"] == "custom" for a in agents()
            ),
        )
        until(lambda: "Explicit" in visible())
        submit(
            "/agent DefaultAgain",
            lambda: any(
                a["name"] == "DefaultAgain" and a["role"] == "reviewer"
                for a in agents()
            ),
        )
        until(lambda: "DefaultAgain" in visible())
        assert len(list(agents())) == 3
        assert all(a["model"] == "local/main" for a in agents())
        assert len(REQUESTS) == 5, "创建agent本身须保持零模型请求"
        os.write(master, b"\x04")
        deadline = time.monotonic() + 15
        while process.poll() is None and time.monotonic() < deadline:
            pump()
        assert process.poll() == 0, visible()
        assert termios.tcgetattr(slave) == original
    finally:
        if process.poll() is None:
            os.killpg(process.pid, signal.SIGKILL)
            process.wait()
        os.close(master)
        os.close(slave)


def main():
    """复制安装映像后在临时目录运行，禁止读真实配置或付费模型。"""
    server = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        with tempfile.TemporaryDirectory(prefix="magumu-default-role-") as temp:
            root = Path(temp)
            binary = root / "installed/magumu"
            binary.parent.mkdir()
            shutil.copy2(BINARY, binary)
            config = root / "global/magumu/config.json"
            config.parent.mkdir(parents=True)
            document = {
                "default_role": "reviewer",
                "default_model": "local/main",
                "summary": {"model": "local/small"},
                "providers": [
                    {
                        "name": "local",
                        "adapter": "openai-chat-completions",
                        "endpoint": f"http://127.0.0.1:{server.server_port}/v1/chat/completions",
                        "api_key_env": None,
                        "models": [
                            {
                                "name": name,
                                "model": name,
                                "context_length": 32768,
                                "max_output_tokens": 4096,
                            }
                            for name in ["main", "small"]
                        ],
                    }
                ],
            }
            config.write_text(json.dumps(document))
            journal = root / "history.jsonl"
            headless(binary, root, config, journal)
            first = snapshot(journal)
            assert next(iter(first["agents"].values()))["role"] == "reviewer"
            first_system = REQUESTS[-1]["messages"][0]["content"]
            assert "# 只读审查者" in first_system
            assert "# 实现者" not in first_system
            assert "DEFAULT_TASK_DATA" not in first_system
            assert REQUESTS[-1]["model"] == "main"
            document["default_role"] = "implementer"
            config.write_text(json.dumps(document))
            headless(binary, root, config, journal)
            restored = snapshot(journal)
            assert next(iter(restored["agents"].values()))["role"] == "reviewer"
            assert REQUESTS[-1]["messages"][0]["content"] == first_system
            headless(binary, root, config)
            assert "# 实现者" in REQUESTS[-1]["messages"][0]["content"]
            document.pop("default_role")
            config.write_text(json.dumps(document))
            headless(binary, root, config)
            assert "# 实现者" in REQUESTS[-1]["messages"][0]["content"]
            assert all(request["model"] == "main" for request in REQUESTS)
            # 角色数组整体替换：明确自定义角色与默认reviewer并存。
            builtin = dict(first["roles"]["reviewer"])
            # Snapshot的可空来源字段须转换为严格配置中的省略字段。
            assert builtin.pop("system_prompt_file", None) is None
            document["roles"] = [
                builtin,
                {
                    "name": "custom",
                    "system_prompt": "CUSTOM_ROLE_ONLY",
                    "tools": [],
                },
            ]
            document["default_role"] = "reviewer"
            config.write_text(json.dumps(document))
            pty_creation(binary, root, config, root / "pty.jsonl")
            assert len(REQUESTS) == 5
            print(
                "默认角色通过：真实HTTP 5次、模板、默认模型、无历史、"
                "恢复不变、VT首次reviewer/明确custom/按默认创建、终端恢复"
            )
    finally:
        server.shutdown()
        server.server_close()
        thread.join()


if __name__ == "__main__":
    main()
