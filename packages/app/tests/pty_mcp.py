#!/usr/bin/env python3
"""2026：固定宿主产物真实PTY验证MCP管理、显式资源/预设和正常退役。"""

import json
from pathlib import Path
import tempfile
from presentation_terminal import Terminal


def main():
    with tempfile.TemporaryDirectory(prefix="magumu-mcp-pty-") as folder:
        root = Path(folder)
        fixture = Path(__file__).resolve().parents[2] / "mcp/tests/fixtures/server.py"
        settings = {
            "providers": [],
            "roles": [{"name": "reader", "system_prompt": "本地测试", "tools": []}],
            "mcp": {
                "servers": {
                    "local": {
                        "connection": {
                            "transport": "stdio",
                            "settings": {
                                "command": "python3",
                                "args": ["-B", str(fixture), str(root / "cancelled")],
                                "directory": str(root),
                            },
                        }
                    }
                }
            },
        }
        terminal = Terminal(root, settings)

        def command(text, marker):
            if "[edit] Builder" not in terminal.visible():
                terminal.send("\x1b")
                terminal.until(
                    lambda: "[edit] Builder" in terminal.visible(),
                    "元数据视图关闭后恢复输入焦点",
                )
            terminal.send("\x1b[200~" + text + "\x1b[201~")
            terminal.until(lambda: text in terminal.visible(), "命令草稿")
            terminal.send("\x1b")
            terminal.until(lambda: "斜杠命令" not in terminal.visible(), "关闭补全")
            terminal.send("\r")
            terminal.until(lambda: marker in terminal.visible(), text)

        try:
            terminal.until(lambda: "MAGUMU" in terminal.visible(), "启动")
            command("/mcp list", "已声明服务器")
            command("/mcp open local", "版本 0")
            # open已显示同一说明；批准必须等待实际注册后的工具代次。
            command("/mcp approve local", "版本 1")
            command("/mcp resources local", "mcp://fixture/note")
            command("/mcp prompts local", "review")
            target = root / "saved-server.json"
            command("/mcp save local " + str(target), "MCP声明已保存")
            document = json.loads(target.read_text())
            assert document["connection"]["transport"] == "stdio"
            assert not document["enabled"]
            assert target.stat().st_mode & 0o777 == 0o600
            command("/mcp close local", "服务器已撤回并关闭")
            terminal.close()
            print("PTY PASS: MCP commands, resources/prompts metadata, save0600, close")
        finally:
            terminal.dispose()


if __name__ == "__main__":
    main()
