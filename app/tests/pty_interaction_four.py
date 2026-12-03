import fcntl
import json
import os
import pty
import re
import select
import shlex
import shutil
import signal
import statistics
import struct
import subprocess
import sys
import tempfile
import termios
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

import pyte


def main():
    binary = os.environ["MAGUMU_BIN"]
    with tempfile.TemporaryDirectory(prefix="magumu-b4-interaction-") as temporary:
        root = Path(temporary)
        frozen = root / "magumu-under-test"
        shutil.copyfile(binary, frozen)
        frozen.chmod(0o700)
        binary = str(frozen)
        project = root / "project"
        project.mkdir()
        presets = project / ".magumu/presets"
        presets.mkdir(parents=True)
        (presets / "review.md").write_text(
            "---\nname: review\ndescription: 本地审阅模板\nparameters:\n  - name: target\n    description: 审阅对象\n---\n审阅 {{target}}；{{{{literal}}}}\n"
        )
        requests = []

        class Model(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_POST(self):
                requests.append(
                    json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                )
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.end_headers()
                body = (
                    "```rust\n"
                    + "".join(f"LINE_{i:03} 中文 code\n" for i in range(300))
                    + "```\nPRESET_OK"
                )
                self.wfile.write(
                    (
                        "data: "
                        + json.dumps({"choices": [{"delta": {"content": body}}]})
                        + "\n\ndata: [DONE]\n\n"
                    ).encode()
                )
                self.wfile.flush()

        server = ThreadingHTTPServer(("127.0.0.1", 0), Model)
        server.daemon_threads = True
        threading.Thread(target=server.serve_forever, daemon=True).start()
        mode = root / "mode"
        mode.write_text("success")
        editor = root / "editor replacement.py"
        editor.write_text(
            f"#!{sys.executable}\n"
            + """import json, os, pathlib, sys, termios, time
root = pathlib.Path(__file__).resolve().parent
path = pathlib.Path(sys.argv[-1])
flags = termios.tcgetattr(0)
record = {"canonical":bool(flags[3] & termios.ICANON),"echo":bool(flags[3] & termios.ECHO),"directory_mode":path.parent.stat().st_mode & 511,"file_mode":path.stat().st_mode & 511,"original":path.read_text(),"path":str(path),"argv":sys.argv}
with (root / "editor-records.jsonl").open("a") as out: out.write(json.dumps(record)+"\\n")
mode = (root / "mode").read_text()
if mode == "fail": sys.exit(17)
if mode == "wait":
    while True: time.sleep(0.1)
if mode == "empty": path.write_text("")
elif mode == "invalid": path.write_bytes(bytes([255]))
else: path.write_text("edited 中文")
"""
        )
        editor.chmod(0o700)
        source = os.environ.get("MAGUMU_EDITOR_SOURCE", "config")
        child_env = {"VISUAL": "/missing/visual", "EDITOR": "/missing/editor"}
        private = root / "private"
        private.mkdir(mode=0o700)
        child_env["TMPDIR"] = str(private)
        argv = [sys.executable, str(editor), str(root)]
        configured = {"argv": argv} if source == "config" else {}
        if source == "spawnfail":
            configured = {"argv": [str(root / "missing-editor")]}
        if source == "visual":
            child_env["VISUAL"] = shlex.join(argv)
        if source == "editor":
            child_env.update(VISUAL="", EDITOR=shlex.join(argv))
        if source == "fallback":
            programs = root / "bin"
            programs.mkdir()
            (programs / "vi").symlink_to(editor)
            child_env.update(VISUAL="", EDITOR="", PATH=str(programs))
        config = root / "config.json"
        config.write_text(
            json.dumps(
                {
                    "roles": [
                        {"name": "reviewer", "system_prompt": "只读规则", "tools": []}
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
                    "external_editor": configured,
                }
            )
        )
        keys = root / "keys.json"
        keys.write_text(
            json.dumps(
                {
                    "which_key": {"delay_ms": 80, "width": 48, "height": 10},
                    "modes": {
                        "edit": {
                            "bindings": [
                                {
                                    "keys": ["Ctrl+x", "文", "a"],
                                    "action": "ui.mouse.toggle",
                                    "hint": "Unicode分组",
                                }
                            ]
                        }
                    },
                }
            )
        )
        master, slave = pty.openpty()
        original = termios.tcgetattr(slave)
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 35, 120, 0, 0))
        screen = pyte.Screen(120, 35)
        stream = pyte.ByteStream(screen)
        output = bytearray()

        process = subprocess.Popen(
            [
                sys.executable,
                "-c",
                "import fcntl,os,sys,termios; fcntl.ioctl(0,termios.TIOCSCTTY,0); os.execv(sys.argv[1],sys.argv[1:])",
                binary,
                "--journal",
                str(root / "journal.jsonl"),
                "--workspace",
                str(project),
                "--trust-project",
                "--config",
                str(config),
                "--keys",
                str(keys),
                "--log-dir",
                str(root / "logs"),
            ],
            stdin=slave,
            stdout=slave,
            stderr=slave,
            start_new_session=True,
            env={
                **os.environ,
                "TERM": "xterm-256color",
                "HOME": str(root),
                "XDG_CONFIG_HOME": str(root / "config"),
                "XDG_STATE_HOME": str(root / "state"),
                "XDG_CACHE_HOME": str(root / "cache"),
                **child_env,
            },
        )

        def pump():
            if select.select([master], [], [], 0.025)[0]:
                try:
                    data = os.read(master, 65536)
                    output.extend(data)
                    stream.feed(data)
                    if b"\x1b[6n" in data:
                        os.write(
                            master,
                            f"\x1b[{screen.cursor.y + 1};{screen.cursor.x + 1}R".encode(),
                        )
                except OSError:
                    pass

        def visible():
            return "\n".join(
                "".join(screen.buffer[y][x].data for x in range(screen.columns))
                for y in range(screen.lines)
            )

        def until(check, label):
            deadline = time.monotonic() + 15
            while time.monotonic() < deadline:
                pump()
                if check():
                    return
                assert process.poll() is None, (label, process.returncode, visible())
            raise AssertionError((label, visible()))

        def send(text):
            os.write(master, text.encode())

        def records():
            path = root / "editor-records.jsonl"
            return (
                [json.loads(line) for line in path.read_text().splitlines()]
                if path.exists()
                else []
            )

        def edit():
            send("\x18\x05")

        def submit(text):
            send(text)
            until(lambda: text in visible(), "command ready")
            send("\x1b")
            until(lambda: "斜杠命令" not in visible(), "command menu dismissed")
            send("\r")

        try:
            until(lambda: "MAGUMU" in visible(), "startup")
            send("seed")
            until(lambda: "seed" in visible(), "draft input")
            style_before = screen.buffer[8][2]
            send("\x17")
            until(lambda: "下一键" in visible(), "delayed which-key")
            points = [
                (x, y)
                for y in range(screen.lines)
                for x in range(screen.columns)
                if screen.buffer[y][x].data == "下"
                and "下一键"
                in "".join(
                    screen.buffer[y][k].data
                    for k in range(x, min(x + 8, screen.columns))
                )
            ]
            assert any(x >= 65 and y >= 23 for x, y in points), (points, visible())
            style_after = screen.buffer[8][2]
            assert (
                style_before.fg,
                style_before.bg,
                style_before.bold,
                style_before.reverse,
            ) == (style_after.fg, style_after.bg, style_after.bold, style_after.reverse)
            hint_top = points[0][1]
            assert screen.buffer[hint_top][119].data in "┐╮┓", visible()
            border_fg = screen.buffer[hint_top][119].fg
            before = screen.buffer[1][1]
            assert not before.reverse, "background must retain its ordinary style"
            send("\x1b")
            until(lambda: "下一键" not in visible(), "escape closes hint")
            send("\x18")
            until(lambda: "分组 · 1" in visible(), "unicode next-key group")
            send("文")
            until(lambda: "Unicode分组" in visible(), "unicode prefix child")
            send("\x7f")
            until(lambda: "分组 · 1" in visible(), "backspace returns to parent")
            send("\x1b")
            until(lambda: "下一键" not in visible(), "unicode hint closed")
            send("x")
            until(lambda: "seedx" in visible(), "focus remains draft")
            edit()
            if source == "spawnfail":
                until(
                    lambda: "external_editor::Io" in visible(), "spawn failure is typed"
                )
                assert "seedx" in visible()
                assert not (termios.tcgetattr(slave)[3] & termios.ICANON)
                assert list(private.iterdir()) == [], (
                    "spawn failure removes private data"
                )
                send("\x04")
                deadline = time.monotonic() + 15
                while process.poll() is None and time.monotonic() < deadline:
                    pump()
                assert process.returncode == 0
                assert termios.tcgetattr(slave)[3] & (
                    termios.ICANON | termios.ECHO
                ) == original[3] & (termios.ICANON | termios.ECHO)
                evidence = os.environ.get("MAGUMU_EVIDENCE")
                if evidence:
                    directory = Path(evidence)
                    directory.mkdir(parents=True, exist_ok=True)
                    (directory / "editor-spawn-failure.json").write_text(
                        json.dumps(
                            {
                                "draft_retained": True,
                                "typed_error": "Io",
                                "private_files_remaining": 0,
                                "raw_restored": True,
                                "terminal_restored_on_exit": True,
                            }
                        )
                    )
                print(
                    "PASS external editor spawn failure: typed error, draft retained, private files removed, terminal restored"
                )
                return
            until(lambda: len(records()) == 1, "editor spawned")
            until(lambda: "edited 中文" in visible(), "editor result installed")
            first = records()[0]
            assert first["original"] == "seedx", first
            assert first["canonical"] and first["echo"], first
            assert first["directory_mode"] == 0o700 and first["file_mode"] == 0o600, (
                first
            )
            assert not Path(first["path"]).exists(), "private temporary file cleaned"
            assert not termios.tcgetattr(slave)[3] & termios.ICANON, "raw restored"
            mode.write_text("fail")
            edit()
            until(lambda: "Exit(17)" in visible(), "typed editor failure")
            assert "edited 中文" in visible()
            mode.write_text("invalid")
            edit()
            until(lambda: "InvalidUtf8" in visible(), "invalid file rejected")
            assert "edited 中文" in visible()
            mode.write_text("wait")
            edit()
            until(lambda: len(records()) == 4, "cancellable editor")
            send("\x03")
            until(lambda: "Cancelled" in visible(), "cancel restores terminal")
            assert "edited 中文" in visible()
            assert not termios.tcgetattr(slave)[3] & termios.ICANON
            mode.write_text("empty")
            edit()
            until(lambda: len(records()) == 5, "empty editor")
            until(
                lambda: (
                    "edited 中文" not in visible()
                    and "编辑器内容已应用" in visible()
                    and not (termios.tcgetattr(slave)[3] & termios.ICANON)
                ),
                "empty file clears draft",
            )
            send("after")
            until(lambda: "after" in visible(), "ordinary input after editor")
            send("\x03")
            send("/keymap")
            until(lambda: "/keymap" in visible(), "keymap command draft")
            send("\x1b")
            until(lambda: "斜杠命令" not in visible(), "dismiss command completion")
            send("\r")
            until(lambda: "键位目录" in visible(), "rich keymap opens")
            send("ui.quit")
            until(
                lambda: "ui.quit" in visible() and "来源" in visible(),
                "search directory",
            )
            send("\r")
            until(lambda: "action:" in visible(), "binding details")
            fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 24, 80, 0, 0))
            screen.resize(24, 80)
            os.kill(process.pid, signal.SIGWINCH)
            until(
                lambda: "ui.quit" in visible() and screen.buffer[3][71].data in "┐╮┓",
                "resize keeps selected binding",
            )
            send("\x1b")
            until(
                lambda: "action:" not in visible() and "▸ [global]" in visible(),
                "details return to list",
            )
            send("\x1b")
            until(lambda: "键位目录" not in visible(), "browser closes")
            submit("/which-key off")
            until(lambda: "/which-key off" not in visible(), "runtime hint disabled")
            send("\x17")
            until(lambda: "Ctrl+w" in visible(), "disabled prefix remains matched")
            stopped = time.monotonic() + 0.2
            while time.monotonic() < stopped:
                pump()
            assert "下一键" not in visible(), "disabled hint must remain absent"
            send("\x1b")
            until(lambda: "Ctrl+w …" not in visible(), "disabled prefix cancelled")
            mode.write_text("success")
            submit("/editor role reviewer")
            until(lambda: len(records()) == 6, "role editor target")
            assert records()[-1]["original"] == "只读规则", records()[-1]
            until(
                lambda: not (termios.tcgetattr(slave)[3] & termios.ICANON),
                "role editor raw restored",
            )
            # 扩宽屏幕，核对完整引用命令及输入样本。
            fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 35, 120, 0, 0))
            screen.resize(35, 120)
            os.kill(process.pid, signal.SIGWINCH)
            for _ in range(10):
                pump()
            submit('/prompt:review "门禁 $(touch marker)"')
            until(lambda: len(requests) == 1, "preset actual HTTP received")
            until(lambda: "PRESET_OK" in visible(), "preset actual HTTP model request")
            assert len(requests) == 1, requests

            def preset_completed():
                path = root / "journal.jsonl"
                if not path.exists():
                    return False
                for line in reversed(path.read_bytes().splitlines()):
                    try:
                        snapshot = json.loads(line)
                    except json.JSONDecodeError:
                        continue
                    runs = list(snapshot.get("runs", {}).values())
                    if not runs or runs[0]["state"] != "Completed":
                        return False
                    assert len(runs) == 1, snapshot
                    assert not snapshot["tasks"], snapshot
                    turns = list(snapshot["turns"].values())
                    assert len(turns) == 1, snapshot
                    assert runs[0]["subject"] == {
                        "ConversationTurn": turns[0]["id"]
                    }, snapshot
                    return True
                return False

            until(preset_completed, "preset ordinary turn completed")
            messages = requests[0]["messages"]
            assert any(
                m["role"] == "user"
                and m["content"] == "审阅 门禁 $(touch marker)；{{literal}}\n"
                for m in messages
            ), messages
            assert any(
                m["role"] == "system" and "只读规则" in m["content"]
                for m in messages
            ), messages
            # 编辑更新角色配置；已发布指令正文保持至显式重载。
            assert all("edited 中文" not in m["content"]
                       for m in messages if m["role"] == "system")
            submit("/editor role reviewer")
            until(lambda: len(records()) == 7, "role configuration read-back")
            assert records()[-1]["original"] == "edited 中文"
            until(lambda: not (termios.tcgetattr(slave)[3] & termios.ICANON),
                  "role read-back restores raw mode")
            assert all(
                "审阅 门禁" not in m["content"]
                for m in messages
                if m["role"] == "system"
            ), messages
            assert not (project / "marker").exists()
            latencies = []
            draft = ""
            for ch in "abcdefghijklmnopqrst":
                draft += ch
                started = time.monotonic()
                send(ch)
                until(
                    lambda draft=draft: draft in visible(), "ordinary input benchmark"
                )
                latencies.append((time.monotonic() - started) * 1000)
            before = re.findall(r"LINE_(\d{3})", visible())[0]
            started = time.monotonic()
            os.write(master, b"\x1b[<64;50;10M" * 3)
            until(
                lambda: re.findall(r"LINE_(\d{3})", visible())[0] != before,
                "scroll benchmark",
            )
            scroll_ms = (time.monotonic() - started) * 1000
            send("\x03")
            send("\x04")
            deadline = time.monotonic() + 15
            while process.poll() is None and time.monotonic() < deadline:
                pump()
            assert process.poll() == 0, (process.poll(), visible())
            restored = termios.tcgetattr(slave)
            assert restored[3] & (termios.ICANON | termios.ECHO) == original[3] & (
                termios.ICANON | termios.ECHO
            )
            assert b"\x1b[?1049l" in output and b"\x1b[?1049h" in output
            evidence = os.environ.get("MAGUMU_EVIDENCE")
            if evidence:
                directory = Path(evidence)
                directory.mkdir(parents=True, exist_ok=True)
                (directory / "interaction-vt.json").write_text(
                    json.dumps(
                        {
                            "cases": [
                                "which-key bottom-right",
                                "no dim background",
                                "focus retained",
                                "editor cooked mode",
                                "0700/0600",
                                "editor success",
                                "editor nonzero",
                                "invalid utf8",
                                "SIGINT cancellation",
                                "empty file",
                                "search/details/resize",
                                "terminal restored",
                            ],
                            "editor_runs": len(records()),
                            "actual_model_requests": len(requests),
                            "editor_source": source,
                            "hint_title_cells": points,
                            "hint_border_fg": border_fg,
                            "background_style_retained": True,
                            "input_p95_ms": sorted(latencies)[18],
                            "input_mean_ms": statistics.mean(latencies),
                            "scroll_first_frame_ms": scroll_ms,
                            "exit": process.returncode,
                        },
                        ensure_ascii=False,
                        indent=2,
                    )
                )
                (directory / "interaction-vt.raw").write_bytes(output)
                shutil.copyfile(
                    directory / "interaction-vt.json",
                    directory / f"interaction-vt-{source}.json",
                )
            print(
                "PASS interaction PTY: hint geometry/focus, private editor success/failure/cancel/empty, rich directory, restoration"
            )
        finally:
            if process.poll() is None:
                process.kill()
                process.wait()
            os.close(master)
            os.close(slave)
            server.shutdown()
            server.server_close()


if __name__ == "__main__":
    main()
