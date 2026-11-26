#!/usr/bin/env python3
"""真实工具与本地SSE：单卡片、语法颜色、差异、stderr、精确F5与窄表格，不调用外网"""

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
from typing import Any
import pyte

ROOT = Path(__file__).resolve().parents[2]
OLD = "fn OLD_VISIBLE() { let n = 1; }\n"
NEW = "fn NEW_VISIBLE() { let n = 2; }\n"
MARKDOWN = """# Markdown verified

**strong** *italic* ~~deleted~~ `inline` [label](https://example.invalid)

1. outer
   - nested
- [x] checked

> quoted

```rust
fn highlighted() { let number = 42; }
```

![alternative](https://example.invalid/image.png)
<script>safe_text_only</script>

| Name | Value | Mode | Owner | State | Path | Extra | Check |
| :--- | ---: | --- | --- | --- | --- | --- | --- |
| ALPHA | BETA中文 | read | builder | done | src/main.rs | preserved | VERIFIED |

TABLE_END
"""


class Model(BaseHTTPRequestHandler):
    """按实际工具历史生成读/写/命令调用，再以固定Markdown验证展示。"""

    requests = []

    def log_message(self, format: str, *args: object) -> None:
        pass

    def do_POST(self):
        request = json.loads(
            self.rfile.read(int(self.headers["Content-Length"]))
        )
        self.requests.append(request)
        tools = [
            message
            for message in request["messages"]
            if message["role"] == "tool"
        ]
        if not tools:
            definitions = request["tools"]
            planned = [
                ("read-card", "Read a UTF-8", {"path": "source.rs"}),
                (
                    "patch-card",
                    "Replace exact",
                    {"path": "source.rs", "expected": OLD, "replacement": NEW},
                ),
                (
                    "exec-card",
                    "Run an explicit",
                    {
                        "program": "sh",
                        "args": [
                            "-c",
                            "i=0; while [ $i -lt 35 ]; do printf 'STDOUT_%s\\n' $i; i=$((i+1)); done; printf 'STDERR_VISIBLE\\n' >&2",
                        ],
                    },
                ),
            ]
            calls = []
            for index, (identity, prefix, args) in enumerate(planned):
                name = next(
                    tool["function"]["name"]
                    for tool in definitions
                    if tool["function"]["description"].startswith(prefix)
                )
                calls.append(
                    {
                        "index": index,
                        "id": identity,
                        "function": {
                            "name": name,
                            "arguments": json.dumps(args),
                        },
                    }
                )
            events: list[dict[str, Any]] = [
                {
                    "choices": [
                        {
                            "delta": {"tool_calls": calls},
                            "finish_reason": "tool_calls",
                        }
                    ]
                }
            ]
        else:
            assert len(tools) == 3
            assert "OLD_VISIBLE" in tools[0]["content"]
            assert (
                "written" in tools[1]["content"]
                and "STDERR_VISIBLE" in tools[2]["content"]
            )
            events = [
                {"choices": [{"delta": {"content": line}}]}
                for line in MARKDOWN.splitlines(keepends=True)
            ]
            events.append({"choices": [{"delta": {}, "finish_reason": "stop"}]})
        body = [
            ("data: " + json.dumps(event, ensure_ascii=False) + "\n\n").encode()
            for event in events
        ] + [b"data: [DONE]\n\n"]
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(sum(map(len, body))))
        self.end_headers()
        for part in body:
            self.wfile.write(part)
            self.wfile.flush()
            time.sleep(0.004)


def main():
    """临时项目运行真实工具，用VT颜色/卡片/详情断言，finally回收PTY。"""
    runtime_build = subprocess.run(
        ["cargo", "build", "-p", "composition_language_lua"],
        cwd=ROOT,
        capture_output=True,
        text=True,
    )
    assert runtime_build.returncode == 0, runtime_build.stderr
    server = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    with tempfile.TemporaryDirectory(prefix="next-conversation-") as temporary:
        root = Path(temporary)
        (root / "source.rs").write_text(OLD)
        config = {
            "version": 2,
            "roles": [
                {
                    "name": "implementer",
                    "system_prompt": "test",
                    "tools": ["fs.read", "fs.patch", "process.exec"],
                    "write": True,
                    "execute": True,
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
                            "context_length": 65536,
                            "max_output_tokens": 8192,
                        }
                    ],
                }
            ],
        }
        (root / "config.json").write_text(json.dumps(config))
        journal = root / "journal.jsonl"
        master, slave = pty.openpty()
        original = termios.tcgetattr(slave)
        # 完整卡片及Markdown同时可见；窄屏行为在后半段独立resize验证。
        fcntl.ioctl(
            slave, termios.TIOCSWINSZ, struct.pack("HHHH", 140, 140, 0, 0)
        )
        screen = pyte.Screen(140, 140)
        stream = pyte.ByteStream(screen)
        output = bytearray()

        def setup():
            os.setsid()
            fcntl.ioctl(0, termios.TIOCSCTTY, 0)

        process = subprocess.Popen(
            [
                os.environ.get("NEXT_AGENTS_BIN", str(ROOT / "target/debug/next-agents")),
                "--workspace",
                temporary,
                "--journal",
                str(journal),
                "--config",
                str(root / "config.json"),
                "--no-log",
            ],
            stdin=slave,
            stdout=slave,
            stderr=slave,
            preexec_fn=setup,
            env={**os.environ, "TERM": "xterm-256color"},
        )

        def pump():
            if select.select([master], [], [], 0.03)[0]:
                try:
                    data = os.read(master, 65536)
                    output.extend(data)
                    stream.feed(data)
                except OSError:
                    pass

        def rows():
            return [
                "".join(screen.buffer[y][x].data for x in range(screen.columns))
                for y in range(screen.lines)
            ]

        def visible():
            return "\n".join(rows())

        def snapshot():
            """以最后可解析Journal记录观测完成状态，容忍追加中的尾部。"""
            if not journal.exists():
                return {}
            for line in reversed(journal.read_bytes().splitlines()):
                try:
                    return json.loads(line)
                except json.JSONDecodeError:
                    pass
            return {}

        def until(check, label, timeout=15):
            deadline = time.monotonic() + timeout
            while time.monotonic() < deadline:
                pump()
                if check():
                    return
                assert process.poll() is None, (
                    label,
                    process.poll(),
                    visible(),
                    output[-1500:],
                )
            raise AssertionError((label, visible(), output[-1500:]))

        def send(value):
            os.write(master, value.encode())

        try:
            until(lambda: "NEXT / AGENTS" in visible(), "initial screen")
            send("/yolo on --workspace\r")
            until(
                lambda: snapshot()
                .get("approval", {})
                .get("workspace", {})
                .get("yolo"),
                "auto approval",
            )
            send("render all display features\r")
            until(
                lambda: (
                    len(snapshot().get("tools", [])) == 3
                    and all(
                        tool.get("finished_ms") for tool in snapshot()["tools"]
                    )
                ),
                "real tools finished",
            )
            until(
                lambda: (
                    "TABLE_END" in visible()
                    and "STDERR_VISIBLE" in visible()
                    and "OLD_VISIBLE" in visible()
                ),
                "prepared cards and markdown",
            )
            text = visible()
            for name in ["fs.read", "fs.patch", "process.exec"]:
                assert text.count("TOOL " + name) == 1, (name, text)
            assert "-fn OLD_VISIBLE" in text and "+fn NEW_VISIBLE" in text
            assert (
                "STDOUT" in text and "STDERR" in text and "折叠 23 行" in text
            )
            assert (root / "source.rs").read_text() == NEW
            # 默认Mocha的mantle/surface0，直接检查实际VT单元格。
            for marker, expected in [
                ("USER", "181825"),
                ("TOOL fs.read", "313244"),
            ]:
                y = next(y for y, line in enumerate(rows()) if marker in line)
                x = rows()[y].index(marker)
                assert screen.buffer[y][x].bg.lower().lstrip("#") == expected, (
                    marker,
                    screen.buffer[y][x],
                )
            y = next(
                y
                for y, line in enumerate(rows())
                if "1 │ fn OLD_VISIBLE" in line
            )
            assert (
                len(
                    {
                        screen.buffer[y][x].fg
                        for x in range(screen.columns)
                        if screen.buffer[y][x].data.strip()
                    }
                )
                > 2
            ), "file content lacks token colours"
            x = rows()[y].index("OLD_VISIBLE")
            send(f"\x1b[<0;{x + 1};{y + 1}M\x1b[<0;{x + 1};{y + 1}m")
            until(
                lambda: "已选择工具 read-card" in visible(),
                "clicked original read card",
            )
            send("\x1b[15~")
            until(
                lambda: (
                    '"name": "fs.read"' in visible()
                    and '"content": "fn OLD_VISIBLE' in visible()
                ),
                "F5 complete original read result",
            )
            assert len(Model.requests) == 2 and len(snapshot()["runs"]) == 1
            send("\x1b")
            until(lambda: '"name": "fs.read"' not in visible(), "close details")
            send("\x1b[17~")
            until(
                lambda: '"name": "fs.patch"' in visible()
                and "+fn NEW_VISIBLE" in visible(),
                "F6 selects patch rather than the previously clicked read card",
            )
            send("\x1b")
            until(lambda: '"name": "fs.patch"' not in visible(), "close diff")
            assert (
                snapshot()["tools"][0]["tool_generation"] == 1
            ), "example binds the original built-in generation"
            runtime = root / "lua-runtime.json"
            suffix = ".dylib" if os.uname().sysname == "Darwin" else ".so"
            runtime.write_text(
                json.dumps(
                    {
                        "name": "lua-runtime",
                        "backend": "native",
                        "path": str(
                            ROOT
                            / "target/debug"
                            / ("libcomposition_language_lua" + suffix)
                        ),
                        "target": {
                            "kind": "backend",
                            "language": "lua",
                            "version": 2,
                        },
                    }
                )
            )
            send("/component load " + str(runtime) + "\r")
            until(
                lambda: "组件 lua-runtime 已加载" in visible(),
                "load Lua runtime",
            )
            send(
                "/component load "
                + str(ROOT / "app/components/tool-presenter.json")
                + "\r"
            )
            until(
                lambda: "文件 source.rs" in visible(),
                "runnable Lua tool presenter example",
            )
            send("/component unload example-tool-presenter\r")
            until(
                lambda: "组件 example-tool-presenter 已退役" in visible()
                and "路径 source.rs" in visible(),
                "example unload restores built-in display",
            )
            assert (
                len(Model.requests) == 2 and len(snapshot()["runs"]) == 1
            ), "display-only examples cannot execute tools"
            fcntl.ioctl(
                slave, termios.TIOCSWINSZ, struct.pack("HHHH", 100, 48, 0, 0)
            )
            screen.resize(lines=100, columns=48)
            os.kill(process.pid, signal.SIGWINCH)
            until(
                lambda: (
                    "Name:" in visible()
                    and "VERIFIED" in visible()
                    and "TABLE_END" in visible()
                ),
                "narrow table field layout",
            )
            assert "ALPHA" in visible() and "BETA中文" in visible()
            send("\x04")
            deadline = time.monotonic() + 12
            while process.poll() is None and time.monotonic() < deadline:
                pump()
            assert process.poll() == 0, (process.poll(), visible())
            assert termios.tcgetattr(slave) == original
            assert b"\x1b[?1049l" in output
            print(
                "PTY PASS: single user/tool cards"
                " -> real read/patch/process results and syntax colours"
                " -> exact F5 raw data -> narrow table fields"
                " -> no repeated tools/model requests -> terminal restored"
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
