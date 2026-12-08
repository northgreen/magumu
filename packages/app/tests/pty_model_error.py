#!/usr/bin/env python3
"""真实终端验证模型请求失败可见，切换模型后能继续对话；仅使用本地 HTTP"""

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


def usage_frame():
    """合成供应商用量，仅验证协议与显示，不代表真实服务命中率。"""
    return "\n\ndata: " + json.dumps(
        {
            "choices": [],
            "usage": {
                "prompt_tokens": 100,
                "completion_tokens": 4,
                "prompt_tokens_details": {
                    "cached_tokens": 60,
                    "cache_write_tokens": 10,
                },
            },
        }
    )


class Model(BaseHTTPRequestHandler):
    """用model标签选择HTTP错误、length截断或成功回复，不请求外网。"""

    request_count = 0

    def log_message(self, format, *args):
        pass

    def do_POST(self):
        Model.request_count += 1
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        assert len(request.get("prompt_cache_key", "")) == 64
        assert request.get("stream_options") == {"include_usage": True}
        if request["model"] == "truncated-model":
            assert request.get("max_tokens") == 8192, (
                "null输出上限应使用模型最大输出能力"
            )
            status = 200
            body = (
                "data: "
                + json.dumps(
                    {"choices": [{"delta": {"content": "VISIBLE_PARTIAL_REPLY"}}]}
                )
                + "\n\ndata: "
                + json.dumps({"choices": [{"delta": {}, "finish_reason": "length"}]})
                + usage_frame()
                + "\n\ndata: [DONE]\n\n"
            ).encode()
            content_type = "text/event-stream"
        elif request["model"] == "invalid-model":
            status = 400
            body = json.dumps(
                {"error": {"message": "Unsupported model name; use valid-model"}}
            ).encode()
            content_type = "application/json"
        else:
            status = 200
            body = (
                "data: "
                + json.dumps({"choices": [{"delta": {"content": "模型已连接"}}]})
                + usage_frame()
                + usage_frame()
                + "\n\ndata: [DONE]\n\n"
            ).encode()
            content_type = "text/event-stream"
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def main(truncated=False):
    """以临时严格配置触发错误再切换有效模型，finally回收进程与服务器。"""
    server = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        with tempfile.TemporaryDirectory(prefix="magumu-error-") as directory:
            root = Path(directory)
            endpoint = f"http://127.0.0.1:{server.server_port}/v1/chat/completions"
            config = {
                "roles": [
                    {
                        "name": "reader",
                        "system_prompt": "只回复文本",
                        "tools": [],
                    }
                ],
                "providers": [
                    {
                        "name": "local",
                        "adapter": "openai-chat-completions",
                        "endpoint": endpoint,
                        "options": {
                            "prompt_cache": {
                                "key_mode": "enabled",
                                "stream_usage": True,
                            }
                        },
                        "models": [
                            {
                                "name": "bad",
                                "model": "invalid-model",
                                "context_length": 32768,
                                "max_output_tokens": 8192,
                                "output_limit": 4096,
                            },
                            {
                                "name": "good",
                                "model": "valid-model",
                                "context_length": 32768,
                                "max_output_tokens": 8192,
                                "output_limit": 4096,
                            },
                        ],
                    }
                ],
            }
            config_path = root / "config.json"
            if truncated:
                config["providers"][0]["models"][0].update(
                    model="truncated-model",
                    output_limit=None,
                    max_output_tokens=8192,
                    output_reserve=8192,
                )
            config_path.write_text(json.dumps(config))
            journal = root / "session.jsonl"
            master, slave = pty.openpty()
            original = termios.tcgetattr(slave)
            fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 30, 120, 0, 0))

            def setup():
                os.setsid()
                fcntl.ioctl(0, termios.TIOCSCTTY, 0)

            process = subprocess.Popen(
                [
                    os.environ.get(
                        "MAGUMU_BIN", str(COMMON.parent / "target/debug/magumu")
                    ),
                    "--config",
                    str(config_path),
                    "--journal",
                    str(journal),
                    "--workspace",
                    directory,
                ],
                stdin=slave,
                stdout=slave,
                stderr=slave,
                preexec_fn=setup,
                env={**os.environ, "TERM": "xterm-256color"},
            )
            output = bytearray()
            screen = pyte.Screen(120, 30)
            screen_stream = pyte.ByteStream(screen)

            def snapshot():
                if not journal.exists():
                    return {}
                for line in reversed(journal.read_bytes().splitlines()):
                    try:
                        return json.loads(line)
                    except json.JSONDecodeError:
                        pass
                return {}

            def visible():
                # 宽字增量覆盖可能保留空stub；按实际VT单元格投影，避免索引空串。
                return "\n".join(
                    "".join(screen.buffer[y][x].data for x in range(screen.columns))
                    for y in range(screen.lines)
                ).encode()

            def until(check):
                deadline = time.monotonic() + 8
                while time.monotonic() < deadline:
                    ready, _, _ = select.select([master], [], [], 0.03)
                    if ready:
                        chunk = os.read(master, 65536)
                        output.extend(chunk)
                        screen_stream.feed(chunk)
                    if check():
                        return
                    assert process.poll() is None, output[-2000:]
                raise AssertionError(output[-3000:])

            try:
                until(lambda: b"MAGUMU" in output)
                os.write(master, "你好\r".encode())
                until(
                    lambda: any(
                        t["state"] == "Failed"
                        for t in snapshot().get("turns", {}).values()
                    )
                )
                until(
                    lambda: (
                        (
                            (
                                "未完整结束".encode() in visible()
                                and b"VISIBLE_PARTIAL_REPLY" in visible()
                            )
                            if truncated
                            else (
                                b"HTTP 400" in visible()
                                and b"Unsupported model name" in visible()
                            )
                        )
                        and b"FAILED" in visible()
                    )
                )
                failure = next(iter(snapshot()["runs"].values()))["error"]
                assert (
                    failure["kind"] == "ModelIncomplete"
                    if truncated
                    else (
                        failure["kind"] == "ModelHttp"
                        and failure["detail"]["status"] == 400
                    )
                )
                if truncated:
                    assert (
                        next(iter(snapshot()["runs"].values()))["text"]
                        == "VISIBLE_PARTIAL_REPLY"
                    )
                    finish = next(iter(snapshot()["runs"].values()))["requests"][-1][
                        "finish"
                    ]
                    assert finish == {
                        "reason": "length",
                        "raw_reason": "length",
                    }
                    assert any(
                        message.get("finish") == finish
                        for session in snapshot()["sessions"].values()
                        for message in session["messages"]
                    )
                assert not snapshot()["tools"], "模型失败测试不应执行工具"
                os.write(master, b"/model local/good\r")
                until(
                    lambda: (
                        next(iter(snapshot()["agents"].values()))["model"]
                        == "local/good"
                    )
                )
                output.clear()
                os.write(master, "再试\r".encode())
                until(
                    lambda: any(
                        t["state"] == "Completed"
                        for t in snapshot().get("turns", {}).values()
                    )
                )
                until(lambda: "模型已连接".encode() in visible())
                until(lambda: "缓存 60.0% · 写 10".encode() in visible())
                completed = next(
                    run
                    for run in snapshot()["runs"].values()
                    if run["state"] == "Completed"
                )
                assert completed["input_tokens"] == 100
                assert completed["requests"][-1]["usage"]["cache_read"] == 60
                os.write(master, b"\x1b[18~")
                until(
                    lambda: (
                        "摘要批次".encode() in visible()
                        and b"M0" in visible()
                        and b"M1" in visible()
                    )
                )
                os.write(master, b"\x1b")
                until(lambda: "摘要批次".encode() not in visible())
                before_flush = Model.request_count
                os.write(master, b"/ctx-flush \r")
                until(
                    lambda: all(
                        session["recovery"].get("materialized") is None
                        for session in snapshot().get("sessions", {}).values()
                    )
                )
                assert Model.request_count == before_flush
                assert len(snapshot()["runs"]) == 2, "刷新不能创建或重放Run"
                before_inspect = snapshot()
                os.write(master, b"/inspect context -- PTY_INSPECT_DRAFT\r")
                until(
                    lambda: (
                        b"INSPECT CONTEXT" in visible()
                        and "没有发送生成请求或提交回收".encode() in visible()
                    )
                )
                assert "只读统一上下文预览".encode() in visible()
                until(lambda: "上下文概览".encode() in visible())

                # 检查实际VT单元格，不能只靠排版函数返回了高亮组就宣称有样式。
                def label_style(label):
                    for y in range(screen.lines):
                        row = screen.buffer[y]
                        text = "".join(row[x].data for x in range(screen.columns))
                        if label in text:
                            for x in range(screen.columns):
                                if row[x].data == label[0]:
                                    return row[x].fg, row[x].bg, row[x].bold
                    raise AssertionError(f"检视文字不可见：{label}")

                assert label_style("上下文概览") != label_style("只读统一上下文预览"), (
                    "概览标题和辅助说明应由主题呈现不同层级"
                )
                assert Model.request_count == before_flush
                assert snapshot()["sessions"] == before_inspect["sessions"]
                assert snapshot()["runs"] == before_inspect["runs"]
                os.write(master, b"\x1b")
                until(lambda: b"INSPECT CONTEXT" not in visible())
                assert any(r["state"] == "Failed" for r in snapshot()["runs"].values())
                os.write(master, b"\x04")
                process.wait(timeout=8)
                assert process.returncode == 0
                assert termios.tcgetattr(slave) == original
                print(
                    f"PTY PASS: {'length truncation with null output limit' if truncated else 'HTTP 400'}"
                    " visible in conversation -> switch model"
                    " -> real streamed reply -> readonly context inspection"
                )
            finally:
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
