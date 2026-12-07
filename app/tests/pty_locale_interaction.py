#!/usr/bin/env python3
"""真实VT覆盖双语候选、which-key、预设、编辑器、授权概览与inspect链。"""

import json
import os
from pathlib import Path
import sys
import tempfile
import termios
import threading
import time
from http.server import ThreadingHTTPServer

from pty_localization import Counter, Terminal


class Integrated(Terminal):
    def configure(self, endpoint):
        super().configure(endpoint)
        document = json.loads(self.configuration.read_text())
        document["localization"] = {"language": "zh-CN"}
        editor = self.directory / "editor with spaces.py"
        editor.write_text(
            "import pathlib,sys\n"
            "p=pathlib.Path(sys.argv[-1])\n"
            "assert p.stat().st_mode & 511 == 384\n"
            "assert p.parent.stat().st_mode & 511 == 448\n"
            "p.write_text('EDITOR_LITERAL $(touch marker)',encoding='utf-8')\n"
        )
        document["external_editor"] = {"argv": [sys.executable, str(editor)]}
        presets = self.directory / "config/magumu/presets"
        presets.mkdir(parents=True)
        (presets / "fixture.md").write_text(
            "---\nname: fixture\ndescription: PRESET_METADATA\n---\n"
            "PRESET_LITERAL $(touch marker)\n"
        )
        self.configuration.write_text(json.dumps(document))

    def command(self, text):
        self.send(text)
        self.until(text)
        self.send("\x1b")
        for _ in range(5):
            self.pump()
        self.send("\r")

    def dismiss(self):
        self.send("\x1b")
        for _ in range(8):
            self.pump()

    def absent(self, text):
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline:
            self.pump()
            if text not in self.visible():
                return
        raise AssertionError(f"still visible {text!r}\n{self.visible()}")


def run():
    server = ThreadingHTTPServer(("127.0.0.1", 0), Counter)
    server.requests = 0
    worker = threading.Thread(target=server.serve_forever, daemon=True)
    worker.start()
    try:
        with tempfile.TemporaryDirectory(prefix="magumu-locale-chain-") as directory:
            terminal = Integrated(directory, f"http://127.0.0.1:{server.server_port}")
            try:
                terminal.until("local/fixture")
                for locale, completion, description, hint, overview, shown in [
                    (
                        "en-US",
                        "Slash commands",
                        "Toggle bottom-right",
                        "Next key",
                        "Context overview",
                        "Prompt metadata shown",
                    ),
                    (
                        "zh-CN",
                        "斜杠命令",
                        "切换右下角",
                        "下一键",
                        "上下文概览",
                        "提示词元数据已显示",
                    ),
                ]:
                    terminal.command(f"/language {locale}")
                    terminal.until(locale)
                    terminal.send("/which")
                    terminal.until(completion)
                    terminal.until(description)
                    terminal.dismiss()
                    terminal.send("\x03")
                    terminal.command("/which-key off")
                    terminal.absent("/which-key off")
                    terminal.send("\x1b[20~")
                    terminal.until("Command palette" if locale == "en-US"
                                   else "命令面板")
                    palette = "Command palette" if locale == "en-US" else "命令面板"
                    # 同一Buffer按契约保留搜索；开始本轮查询前明确清空旧语言查询。
                    terminal.send("\x7f" * 64)
                    terminal.until(f"{palette} ·  ·")
                    # F9执行全局动作；斜杠译文已由上面的补全断言覆盖。
                    action = "ui.which_key.toggle"
                    terminal.send(action)
                    terminal.until(f"{palette} · {action}")
                    terminal.send("\r")
                    terminal.absent(palette)
                    terminal.send("\x03")
                    terminal.send("\x17")
                    terminal.until(hint)
                    terminal.dismiss()
                    terminal.send("focus-proof")
                    terminal.until("focus-proof")
                    terminal.send("\x03")
                    terminal.command("/prompt list")
                    terminal.until(shown)
                    terminal.until("Prompt presets" if locale == "en-US" else "预设提示词")
                    terminal.until("PRESET_METADATA")
                    terminal.dismiss()
                    terminal.send("\x18\x05")
                    terminal.until("EDITOR_LITERAL $(touch marker)")
                    assert not termios.tcgetattr(terminal.slave)[3] & termios.ICANON
                    terminal.send("\x03")
                    terminal.command("/yolo status")
                    terminal.until("YOLO")
                    terminal.until("regex rules" if locale == "en-US" else "正则规则")
                    terminal.command("/inspect context -- FROZEN_LITERAL")
                    terminal.until(overview)
                    terminal.until("Candidate estimate" if locale == "en-US"
                                   else "候选估算")
                    terminal.dismiss()
                    terminal.send("focus-retained")
                    terminal.until("focus-retained")
                    terminal.send("\x03")
                assert server.requests == 0
                assert not (Path(directory) / "marker").exists()
            finally:
                terminal.close()
    finally:
        server.shutdown()
        server.server_close()
        worker.join(timeout=3)
    print(
        "PTY PASS: bilingual candidate→which-key→preset/editor→approval/inspect; "
        "focus retained; zero HTTP; terminal restored"
    )


if __name__ == "__main__":
    run()
