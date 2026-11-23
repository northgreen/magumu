#!/usr/bin/env python3
"""安装双产物的独立worker冒烟：真实本地SSE、CJK图型与终端恢复"""

from http.server import ThreadingHTTPServer
from pathlib import Path
import tempfile
import threading

import pty_presentation as presentation
from presentation_terminal import BINARY, Terminal


def main():
    """仅使用指定安装双产物，回环模型验证CJK图形并回收终端与服务器。"""
    worker = BINARY.with_name("next-diagram-worker")
    assert BINARY.is_file() and worker.is_file(), "安装目录必须同时包含两个产物"
    presentation.Model.requests = []
    presentation.Model.release.clear()
    presentation.OPEN = "```mermaid\nflowchart LR\n A[开始] --> B[完成]\n"
    presentation.CLOSE = (
        "```\n\n```mermaid\nmindmap\n root((中心))\n  分支\n```\n"
    )
    server = ThreadingHTTPServer(("127.0.0.1", 0), presentation.Model)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        with tempfile.TemporaryDirectory(
            prefix="installed diagram 中文 & "
        ) as temporary:
            root = Path(temporary)
            (root / ".git").mkdir()
            config = {
                "version": 2,
                "roles": [
                    {
                        "name": "reader",
                        "system_prompt": "local test",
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
            }
            terminal = Terminal(root, config)
            try:
                terminal.until(
                    lambda: "Builder" in terminal.visible(), "安装宿主启动"
                )
                terminal.submit("render packaged diagrams")
                terminal.until(
                    lambda: "flowchart LR" in terminal.visible(), "未闭合源码"
                )
                presentation.Model.release.set()
                terminal.until(
                    lambda: all(
                        label in terminal.visible()
                        for label in ["开始", "完成", "中心", "分支"]
                    )
                    and "flowchart LR" not in terminal.visible()
                    and "mindmap" not in terminal.visible(),
                    "邻接worker真实生成CJK flowchart与mindmap",
                )
                terminal.until(
                    lambda: any(
                        run["state"] == "Completed"
                        for run in terminal.snapshot().get("runs", {}).values()
                    ),
                    "本地SSE完成",
                )
                assert len(presentation.Model.requests) == 1
                terminal.close()
                print("PASS: 安装双产物/邻接worker/CJK多图型/本地SSE/终端恢复")
            finally:
                presentation.Model.release.set()
                terminal.dispose()
    finally:
        server.shutdown()
        server.server_close()


if __name__ == "__main__":
    main()
