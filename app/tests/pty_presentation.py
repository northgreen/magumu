#!/usr/bin/env python3
"""真实agent SSE回复、主题配置/命令、Mermaid与固定宿主动态renderer验收"""

import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
import signal
from pathlib import Path
import subprocess
import tempfile
import termios
import threading

from presentation_terminal import BINARY, ROOT, TARGET, Terminal

OPEN = "# LIVE_DIAGRAM\n\n```mermaid\nflowchart LR\n A[DiagramStart] --> B[DiagramEnd]\n"
CLOSE = "```\n\n```mermaid\nmindmap\n root((RootMind))\n  LeafMind\n```\n"
ERROR = "# ERROR_CASE\n\n```mermaid\npie\n title UNSUPPORTED_ORIGINAL\n```\n"


class Model(BaseHTTPRequestHandler):
    """围栏闭合由测试线程释放，模拟未完成图形到完整图形的实际流转换。"""

    requests = []
    release = threading.Event()

    def log_message(self, format: str, *args: object) -> None:
        pass

    def emit(self, content):
        event = {"choices": [{"delta": {"content": content}}]}
        self.wfile.write(("data: " + json.dumps(event) + "\n\n").encode())
        self.wfile.flush()

    def do_POST(self):
        request = json.loads(
            self.rfile.read(int(self.headers["Content-Length"]))
        )
        self.requests.append(request)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Connection", "close")
        self.end_headers()
        if len(self.requests) == 1:
            self.emit(OPEN)
            assert self.release.wait(30), "测试未释放闭合围栏"
            self.emit(CLOSE)
        else:
            self.emit(ERROR)
        self.wfile.write(
            b'data: {"choices":[{"delta":{},"finish_reason":"stop"}]}\n\n'
        )
        self.wfile.write(b"data: [DONE]\n\n")
        self.wfile.flush()


def native_renderer(terminal, directory, version, host_digest):
    """测试调用方持有外层集成锁，内嵌Cargo不能再次获取同一把锁。"""
    package = directory / "renderer"
    package.mkdir(exist_ok=True)
    name = "presentation_late_diagram"
    manifest = f"""[package]
name="{name}"
version="0.1.0"
edition="2024"
[lib]
crate-type=["cdylib"]
path="lib.rs"
[dependencies]
composition_native={{path={json.dumps(str(ROOT / "compat-native"))}}}
next_tui={{path={json.dumps(str(ROOT / "tui"))}}}
[profile.dev]
debug=0
incremental=false
"""
    (package / "Cargo.toml").write_text(manifest)
    source = (ROOT / "app/tests/fixtures/diagram_module.rs").read_text()
    (package / "lib.rs").write_text(
        source.replace("LATE_DIAGRAM_VERSION", version)
    )
    # 输出写临时文件，避免管道填满时编译器与PTY相互等待。
    with (directory / "build.log").open("wb") as output:
        build = subprocess.Popen(
            [
                "rtk",
                "proxy",
                "cargo",
                "build",
                "--offline",
                "--manifest-path",
                str(package / "Cargo.toml"),
                "--target-dir",
                str(TARGET),
            ],
            stdout=output,
            stderr=output,
            start_new_session=True,
        )
        try:
            terminal.until(
                lambda: build.poll() is not None,
                "动态renderer编译",
                timeout=180,
            )
        finally:
            if build.poll() is None:
                os.killpg(build.pid, signal.SIGTERM)
                try:
                    build.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    os.killpg(build.pid, signal.SIGKILL)
                    build.wait()
    assert build.returncode == 0, (directory / "build.log").read_text()
    assert hashlib.sha256(BINARY.read_bytes()).hexdigest() == host_digest
    return TARGET / "debug" / ("lib" + name + ".so")


def cleanup_native():
    """只回收本测试包，不清理共享依赖或其他工作线产物。"""
    name = "presentation_late_diagram"
    import shutil

    for base, pattern in [
        (TARGET / "debug", f"lib{name}.*"),
        (TARGET / "debug/deps", f"*{name}*"),
        (TARGET / "debug/.fingerprint", f"{name}-*"),
    ]:
        for path in base.glob(pattern):
            if path.is_dir():
                shutil.rmtree(path)
            else:
                path.unlink()


def invalid_theme_startup(directory, config):
    """颜色/链接的最终校验失败必须停止启动并恢复终端，不能发送请求。"""
    overrides = [
        {"palette": {"custom": "#not-a-color"}},
        {
            "groups": {
                "diagram.text": {"kind": "link", "group": "missing.group"}
            }
        },
        {"groups": {"diagram.text": {"kind": "link", "group": "diagram.text"}}},
        {
            "groups": {
                "diagram.text": {
                    "kind": "style",
                    "add": ["bold"],
                    "remove": ["bold"],
                }
            }
        },
    ]
    requests = len(Model.requests)
    for index, override in enumerate(overrides):
        root = directory / ("invalid-theme-" + str(index))
        root.mkdir()
        bad = json.loads(json.dumps(config))
        bad["theme"]["overrides"] = override
        terminal = Terminal(root, bad)
        try:
            terminal.until(
                lambda: terminal.process.poll() is not None,
                "坏主题在启动阶段失败",
            )
            assert terminal.process.returncode != 0, terminal.visible()
            assert "主题配置失败" in terminal.visible(), terminal.visible()
            assert termios.tcgetattr(terminal.slave) == terminal.original
            assert not terminal.snapshot().get("runs", {})
        finally:
            terminal.dispose()
    assert len(Model.requests) == requests


def submit_task(terminal, text, expected_runs):
    """先观察真实输入，再显式提交；不以重试Enter掩盖输入路由故障。"""
    terminal.send("\x17i")
    terminal.send("\x1b[200~" + text + "\x1b[201~")
    terminal.until(lambda: text in terminal.visible(), "任务草稿可见：" + text)
    terminal.send("\r")
    terminal.until(
        lambda: len(terminal.snapshot().get("runs", {})) == expected_runs,
        "任务已提交：" + text,
    )


def main():
    """真实终端验证主题/图形及晚编译展示器，最终回收宿主与服务器。"""
    Model.requests = []
    Model.release.clear()
    server = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    host_digest = hashlib.sha256(BINARY.read_bytes()).hexdigest()
    evidence = {"date": "2026-11-23", "host_sha256": host_digest, "screens": {}}
    try:
        with tempfile.TemporaryDirectory(
            prefix="next-presentation-pty-"
        ) as temporary:
            root = Path(temporary)
            (root / ".git").mkdir()
            (root / "AGENTS.md").write_text("PROJECT_PRESENTATION_RULE")
            global_root = root / "global/next-agents"
            global_root.mkdir(parents=True)
            (global_root / "AGENTS.md").write_text("GLOBAL_PRESENTATION_RULE")
            config = {
                "version": 2,
                "roles": [
                    {
                        "name": "reader",
                        "system_prompt": "ROLE_PRESENTATION",
                        "tools": [],
                    }
                ],
                "providers": [
                    {
                        "name": "local",
                        "adapter": "openai-chat-completions",
                        "endpoint": f"http://127.0.0.1:{server.server_port}/v1/chat/completions",
                        "models": [
                            {
                                "name": "diagram",
                                "model": "local-only",
                                "context_length": 32768,
                                "max_output_tokens": 4096,
                            }
                        ],
                    }
                ],
                "theme": {
                    "theme": "mocha",
                    "color_mode": "truecolor",
                    "overrides": {
                        "groups": {
                            "diagram.text": {
                                "kind": "style",
                                "foreground": "#12ab34",
                            }
                        }
                    },
                },
            }
            terminal = Terminal(root, config)
            try:
                terminal.until(
                    lambda: "Builder" in terminal.visible(), "生产启动"
                )
                submit_task(terminal, "render local diagrams", 1)
                terminal.until(
                    lambda: "flowchart LR" in terminal.visible(),
                    "未闭合保留源码",
                )
                evidence["screens"]["unclosed_source"] = terminal.visible()
                assert (
                    "GLOBAL_PRESENTATION_RULE"
                    in Model.requests[0]["messages"][0]["content"]
                )
                assert (
                    "PROJECT_PRESENTATION_RULE"
                    in Model.requests[0]["messages"][0]["content"]
                )
                assert (
                    "ROLE_PRESENTATION"
                    in Model.requests[0]["messages"][0]["content"]
                )
                Model.release.set()
                terminal.until(
                    lambda: "RootMind" in terminal.visible()
                    and "flowchart LR" not in terminal.visible(),
                    "agent回复真实成图",
                )
                terminal.until(
                    lambda: any(
                        task["state"] == "AwaitingReview"
                        for task in terminal.snapshot()
                        .get("tasks", {})
                        .values()
                    ),
                    "实际任务完成",
                )
                assert (
                    terminal.color("DiagramStart") == "12ab34"
                ), terminal.color("DiagramStart")
                heading_before = terminal.color("LIVE_DIAGRAM")
                evidence["screens"][
                    "rendered_mermaid_mindmap"
                ] = terminal.visible()
                evidence["diagram_override_fg"] = terminal.color("DiagramStart")
                evidence["mocha_heading_fg"] = heading_before
                terminal.command("/theme select latte", "主题 latte")
                terminal.until(
                    lambda: terminal.color("LIVE_DIAGRAM") != heading_before,
                    "主题实际paint",
                )
                evidence["latte_heading_fg"] = terminal.color("LIVE_DIAGRAM")
                evidence["screens"]["latte"] = terminal.visible()
                assert (
                    terminal.color("DiagramStart") == "12ab34"
                ), "主题选择丢失用户覆盖"
                terminal.command(
                    "/theme group diagram.source", "diagram.source ·"
                )
                terminal.command("/theme select unknown", "未知主题")
                terminal.command("/theme snapshot", "主题 latte")
                terminal.command("/theme reload", "主题重载")
                terminal.command("/diagram-source on", "显示源码")
                terminal.until(
                    lambda: "flowchart LR" in terminal.visible(), "源码开关打开"
                )
                evidence["screens"]["source_toggle"] = terminal.visible()
                terminal.command("/diagram-source off", "显示图表")
                terminal.until(
                    lambda: "flowchart LR" not in terminal.visible(),
                    "源码开关关闭",
                )
                terminal.resize(80, 60)
                terminal.until(
                    lambda: "DiagramStart" in terminal.visible(), "80列窄窗口"
                )
                evidence["screens"]["narrow_80_columns"] = terminal.visible()
                assert "无法布局" not in terminal.visible()
                terminal.resize(160, 60)
                submit_task(terminal, "show unsupported diagram", 2)
                terminal.until(
                    lambda: "UNSUPPORTED_ORIGINAL" in terminal.visible()
                    and "Unsupported" in terminal.visible(),
                    "错误类型和原文回退",
                )
                evidence["screens"]["unsupported_fallback"] = terminal.visible()
                terminal.until(
                    lambda: len(terminal.snapshot().get("runs", {})) == 2
                    and all(
                        run["state"] == "Completed"
                        for run in terminal.snapshot()["runs"].values()
                    ),
                    "第二请求完成",
                )
                snapshot = terminal.snapshot()
                records = [
                    record
                    for run in snapshot["runs"].values()
                    for record in run["requests"]
                ]
                assert len(records) == 2
                assert all(
                    record["instructions"]["generation"] == 1
                    for record in records
                )
                # inventory中的摘要标识冻结来源；system保留实际正文，不注入摘要噪声。
                digests = {record["instructions"]["digest"] for record in records}
                assert len(digests) == 1 and len(next(iter(digests))) == 64
                for marker in ["ROLE_PRESENTATION", "GLOBAL_PRESENTATION_RULE",
                               "PROJECT_PRESENTATION_RULE"]:
                    assert all(marker in record["system_prompt"] for record in records)
                    assert all(any(message["role"] == "system"
                                   and marker in message["content"]
                                   for message in request["messages"])
                               for request in Model.requests)
                native = native_renderer(
                    terminal, root, "LateDiagramOne", host_digest
                )
                manifest = root / "renderer.json"
                manifest.write_text(
                    json.dumps(
                        {
                            "name": "late-diagram",
                            "backend": "native",
                            "path": str(native),
                            "target": {
                                "kind": "service",
                                "interface": "ui.diagram_renderer/v1",
                                "ui": True,
                            },
                        }
                    )
                )
                terminal.command(
                    "/component-load " + str(manifest), "LateDiagramOne"
                )
                evidence["screens"]["late_native_one"] = terminal.visible()
                native_renderer(terminal, root, "LateDiagramTwo", host_digest)
                terminal.command(
                    "/component-reload late-diagram", "LateDiagramTwo"
                )
                evidence["screens"]["late_native_two"] = terminal.visible()
                terminal.command(
                    "/component-unload late-diagram", "组件 late-diagram 已退役"
                )
                terminal.until(
                    lambda: "LateDiagramTwo" not in terminal.visible()
                    and "UNSUPPORTED_ORIGINAL" in terminal.visible(),
                    "卸载renderer源码回退",
                )
                after = terminal.snapshot()
                assert len(after["runs"]) == 2 and not after["tools"]
                assert (
                    len(Model.requests) == 2
                ), "主题或renderer动作重放模型请求"
                assert (
                    hashlib.sha256(BINARY.read_bytes()).hexdigest()
                    == host_digest
                )
                evidence["screens"]["renderer_unloaded"] = terminal.visible()
                evidence["actual_http_requests"] = len(Model.requests)
                evidence["runs_after_all_actions"] = len(after["runs"])
                evidence["tools_after_all_actions"] = len(after["tools"])
                evidence["request_instruction_inventories"] = [
                    record["instructions"] for record in records
                ]
                terminal.close()
                evidence["terminal_restored"] = True
                invalid_theme_startup(root, config)
                evidence["invalid_theme_startups_rejected"] = 4
                destination = os.environ.get("NEXT_PRESENTATION_EVIDENCE")
                if destination:
                    Path(destination).write_text(
                        json.dumps(evidence, ensure_ascii=False, indent=2),
                        encoding="utf-8",
                    )
                print(
                    "PASS: agent真实SSE/冻结指令来源/Mermaid+mindmap/主题实际颜色/源码/窄窗口/错误回退/固定宿主动态renderer/无重放/终端恢复"
                )
            finally:
                Model.release.set()
                terminal.dispose()
                cleanup_native()
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=2)


if __name__ == "__main__":
    main()
