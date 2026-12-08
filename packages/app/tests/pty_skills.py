#!/usr/bin/env python3
"""2026：真实 PTY、本地 HTTP 和 Journal 验证 Skills 的端到端行为。"""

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
REQUESTS = []


class Model(BaseHTTPRequestHandler):
    """只运行本地 SSE；READ_SKILL 提交普通 fs.read，其他消息直接完成。"""

    def log_message(self, *args):
        pass

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        REQUESTS.append(request)
        messages = request["messages"]
        # 请求可追加运行时数据尾部；按真实用户正文识别这一步。
        read_requested = any(
            message["role"] == "user" and "READ_SKILL" in message["content"]
            for message in messages
        )
        if len(REQUESTS) == 2 and read_requested:
            tool = next(
                t["function"]["name"]
                for t in request["tools"]
                if "start_line" in t["function"]["parameters"].get("properties", {})
            )
            delta = {
                "tool_calls": [
                    {
                        "index": 0,
                        "id": "read-skill",
                        "function": {
                            "name": tool,
                            "arguments": json.dumps(
                                {"path": ".magumu/skills/project/SKILL.md"}
                            ),
                        },
                    }
                ]
            }
            finish = "tool_calls"
        else:
            delta = {"content": f"SKILL_REPLY_{len(REQUESTS)}"}
            finish = "stop"
        body = (
            "data: "
            + json.dumps({"choices": [{"delta": delta, "finish_reason": finish}]})
            + "\n\ndata: [DONE]\n\n"
        ).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def main():
    """隔离来源和权限；每个断言以实际请求、屏幕或落盘记录为依据。"""
    server = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    with tempfile.TemporaryDirectory(prefix="skills-pty-") as temporary:
        root = Path(temporary)
        project = root / "project"
        (project / ".git").mkdir(parents=True)
        global_root = root / "config/magumu"
        skill = global_root / "skills/alpha/SKILL.md"
        skill.parent.mkdir(parents=True)
        project_skill = project / ".magumu/skills/project/SKILL.md"
        project_skill.parent.mkdir(parents=True)

        def save(
            body="GLOBAL_BODY_ONLY_ON_USE @secret.txt", desc="Alpha skill metadata"
        ):
            skill.write_text(f"---\nname: alpha\ndescription: {desc}\n---\n{body}\n")

        save()
        (project / "secret.txt").write_text("UNREQUESTED_FILE_CONTENT")
        project_skill.write_text(
            "---\nname: project\ndescription: Project skill metadata\n---\n"
            "PROJECT_BODY_ONLY_ON_READ\n"
        )
        hidden = global_root / "skills/hidden/SKILL.md"
        hidden.parent.mkdir()
        hidden.write_text(
            "---\nname: hidden\ndescription: Hidden metadata\n"
            "disable-model-invocation: true\n---\nHIDDEN_BODY\n"
        )
        config = {
            "roles": [
                {
                    "name": "builder",
                    "mode": "replace",
                    "system_prompt": "ROLE_SKILLS_TEST",
                    "tools": ["fs.read"],
                    "write": False,
                }
            ],
            "providers": [
                {
                    "name": "local",
                    "adapter": "openai-chat-completions",
                    "endpoint": f"http://127.0.0.1:{server.server_port}/v1/chat/completions",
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
        journal = root / "journal.jsonl"
        master, slave = pty.openpty()
        original = termios.tcgetattr(slave)
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 45, 160, 0, 0))
        screen = pyte.Screen(160, 45)
        stream = pyte.ByteStream(screen)

        def child():
            os.setsid()
            fcntl.ioctl(0, termios.TIOCSCTTY, 0)

        env = {
            "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
            "HOME": str(root / "home"),
            "XDG_CONFIG_HOME": str(root / "config"),
            "XDG_STATE_HOME": str(root / "state"),
            "XDG_CACHE_HOME": str(root / "cache"),
            "TERM": "xterm-256color",
        }
        process = subprocess.Popen(
            [
                str(BINARY),
                "--config",
                str(config_path),
                "--workspace",
                str(project),
                "--trust-project",
                "--journal",
                str(journal),
                "--log-dir",
                str(root / "log"),
                "--log-level",
                "debug",
            ],
            stdin=slave,
            stdout=slave,
            stderr=slave,
            env=env,
            preexec_fn=child,
        )

        def visible():
            return "\n".join(
                "".join(screen.buffer[y][x].data for x in range(screen.columns))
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
            deadline = time.monotonic() + 15
            while time.monotonic() < deadline:
                pump()
                if predicate():
                    return
                assert process.poll() is None, (label, process.returncode, visible())
            log = root / "log/diagnostic.jsonl"
            detail = log.read_text().splitlines()[-20:] if log.exists() else []
            raise AssertionError((label, visible(), len(REQUESTS), detail))

        def snapshot():
            if not journal.exists():
                return {}
            for line in reversed(journal.read_bytes().splitlines()):
                try:
                    return json.loads(line)
                except json.JSONDecodeError:
                    pass
            return {}

        def command(text, marker=None):
            os.write(master, b"\x1b")
            pump(0.15)
            os.write(master, b"\x17i")
            pump(0.15)
            os.write(master, ("\x1b[200~" + text + "\x1b[201~").encode())
            pump(0.2)
            os.write(master, b"\r")
            if marker:
                wait(lambda: marker in visible(), marker)

        def task(text, count):
            command(text)
            wait(lambda: len(REQUESTS) == count, f"HTTP {count}")
            wait(
                lambda: all(
                    t["state"] == "Completed"
                    for t in snapshot().get("turns", {}).values()
                ),
                "Completed",
            )
            pump(0.2)

        def materialization_epoch():
            session = next(iter(snapshot()["sessions"].values()))
            return session["recovery"]["materialization_epoch"]

        def agent_focus():
            # Esc 回收来源浮窗；全局框架动作重新聚焦原 agent 编辑器。
            os.write(master, b"\x1b")
            pump(0.15)
            os.write(master, b"\x17i")
            pump(0.25)

        try:
            wait(lambda: "builder" in visible().lower(), "builder startup")
            command("/skill list", "Alpha skill metadata")
            assert "GLOBAL_BODY_ONLY_ON_USE" not in visible()
            assert not snapshot().get("runs")
            assert REQUESTS == []
            command("/skill show alpha", str(skill))
            assert not snapshot().get("runs")
            agent_focus()
            os.write(master, b"/skill use al")
            pump(0.25)
            wait(lambda: "Alpha skill metadata" in visible(), "argument completion")
            os.write(master, b"\t")
            pump(0.3)
            assert "/skill use alpha" in visible(), visible()
            assert REQUESTS == []
            os.write(master, b"\x7f" * 32)
            pump(0.2)
            os.write(master, b"/skill:al")
            wait(lambda: "Alpha skill metadata" in visible(), "Pi name completion")
            os.write(master, b"\t")
            pump(0.3)
            assert "/skill:alpha" in visible()
            assert REQUESTS == []
            assert not snapshot().get("runs")
            os.write(master, b"\x7f" * 32)
            pump(0.2)
            task("PLAIN_METADATA_ONLY", 1)
            initial_epoch = materialization_epoch()
            system = REQUESTS[0]["messages"][0]["content"]
            assert "Alpha skill metadata" in system and str(skill) in system
            assert "Project skill metadata" in system
            assert "GLOBAL_BODY_ONLY_ON_USE" not in system
            assert "PROJECT_BODY_ONLY_ON_READ" not in system
            assert "Hidden metadata" not in system
            task("READ_SKILL", 3)
            encoded = json.dumps(REQUESTS[2]["messages"])
            assert "PROJECT_BODY_ONLY_ON_READ" in encoded, [
                message
                for message in REQUESTS[2]["messages"]
                if message["role"] == "tool"
            ]
            args = " --flag='two words'  trailing  "
            task("/skill use alpha -- " + args, 4)
            user = next(
                message["content"]
                for message in REQUESTS[3]["messages"]
                if message["role"] == "user"
                and "GLOBAL_BODY_ONLY_ON_USE" in message["content"]
            )
            assert "GLOBAL_BODY_ONLY_ON_USE" in user
            assert args in user and str(skill) in user
            assert "相对路径基准" in user
            task("/skill:alpha pi-args", 5)
            pi_user = next(
                message["content"]
                for message in reversed(REQUESTS[4]["messages"])
                if message["role"] == "user" and "pi-args" in message["content"]
            )
            assert "GLOBAL_BODY_ONLY_ON_USE" in pi_user
            save(body="BODY_CHANGED_WITHOUT_METADATA")
            command("/skill reload", "技能目录已重载（版本 2）")
            task("AFTER_BODY_RELOAD", 6)
            assert REQUESTS[5]["messages"][0]["content"] == system
            assert materialization_epoch() == initial_epoch
            assert "BODY_CHANGED_WITHOUT_METADATA" not in json.dumps(REQUESTS[5])
            assert (
                REQUESTS[5]["messages"][: len(REQUESTS[4]["messages"]) - 1]
                == REQUESTS[4]["messages"][:-1]
            )
            save(body="BODY_CHANGED_WITHOUT_METADATA", desc="Updated alpha metadata")
            command("/skill reload", "技能目录已重载（版本 3）")
            task("AFTER_METADATA_RELOAD", 7)
            assert "Updated alpha metadata" in REQUESTS[6]["messages"][0]["content"]
            assert REQUESTS[6]["messages"][0]["content"] != system
            assert materialization_epoch() > initial_epoch
            task("/skill:alpha after-reload-args", 8)
            assert any(
                message["role"] == "user"
                and "BODY_CHANGED_WITHOUT_METADATA" in message["content"]
                for message in REQUESTS[7]["messages"]
            )
            hidden.unlink()
            command("/skill reload", "技能目录已重载（版本 4）")
            command("/skill:hidden rejected", "命令不存在或已卸载")
            assert len(REQUESTS) == 8
            for request in REQUESTS:
                assert "UNREQUESTED_FILE_CONTENT" not in json.dumps(request)
                assert len(request["tools"]) == 1
                assert request["tools"][0]["function"]["name"] == "t_66732e72656164"
            before = snapshot()
            assert len(before["runs"]) == 7
            assert all(not a.get("write", False) for a in before["agents"].values())
            assert "pi-args" in journal.read_text()
            os.write(master, b"\x04")
            wait(lambda: process.poll() is not None, "shutdown")
            assert process.returncode == 0
            assert termios.tcgetattr(slave) == original
            # 真正重新打开 Journal 并启动恢复，headless 模式只提交一条普通任务。
            recovered = subprocess.run(
                [
                    str(BINARY),
                    "--config",
                    str(config_path),
                    "--workspace",
                    str(project),
                    "--trust-project",
                    "--journal",
                    str(journal),
                    "--no-log",
                    "--headless",
                    "--prompt",
                    "RECOVERY_PLAIN",
                ],
                env=env,
                capture_output=True,
                text=True,
                timeout=20,
            )
            assert recovered.returncode == 0, recovered.stderr
            assert "pi-args" in json.dumps(REQUESTS[-1]["messages"])
            assert (
                "BODY_CHANGED_WITHOUT_METADATA"
                not in REQUESTS[-1]["messages"][0]["content"]
            )
            print(
                "Skills PTY/HTTP 通过：list/show零Run、补全零请求、双入口、按需read、权限、稳定前缀、重载、Journal恢复"
            )
        finally:
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()
            os.close(master)
            os.close(slave)
            server.shutdown()
            server.server_close()


if __name__ == "__main__":
    main()
