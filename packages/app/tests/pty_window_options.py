#!/usr/bin/env python3
"""真实VT验证四flavor/单色的共享分割线、浮窗边框、遮罩恢复及补全无dim"""

import json
import os
from pathlib import Path
import tempfile

from presentation_terminal import Terminal


def probe(terminal):
    """固定探针在浮窗覆盖区域外，保留真实VT属性而非剥除ANSI的文本。"""
    cell = terminal.screen.buffer[0][2]
    return (cell.data, cell.fg, cell.bg, cell.bold)


def run_case(flavor, mode):
    """所有模型端点均为未使用的本地地址，窗口动作须保持零Run。"""
    with tempfile.TemporaryDirectory(prefix="magumu-window-vt-") as temporary:
        root = Path(temporary)
        config = {
            "roles": [
                {
                    "name": "reader",
                    "system_prompt": "仅用于本地窗口验收",
                    "tools": [],
                }
            ],
            "providers": [
                {
                    "name": "local",
                    "adapter": "openai-chat-completions",
                    "endpoint": "http://127.0.0.1:9/v1/chat/completions",
                    "models": [
                        {
                            "name": "test",
                            "model": "local-only",
                            "context_length": 32768,
                            "max_output_tokens": 1024,
                        }
                    ],
                }
            ],
            "theme": {"theme": flavor, "color_mode": mode},
            "localization": {"language": "zh-CN"},
        }
        terminal = Terminal(root, config)
        evidence = {}
        try:
            terminal.until(lambda: "MAGUMU" in terminal.visible(), "初始帧")
            terminal.until(
                lambda: terminal.screen.buffer[52][159].data == "─",
                "无外框主面板及实际共享横线",
            )
            before = probe(terminal)
            assert terminal.screen.buffer[0][0].data != "┌"
            assert terminal.screen.buffer[52][26].data == "┴", terminal.visible()
            terminal.send("\x1b[20~")  # F9：命令面板，经全局Keymap路由
            terminal.until(
                lambda: "命令面板" in terminal.visible(), "Palette浮窗"
            )
            terminal.until(lambda: probe(terminal) != before, "浮窗暗化底层")
            shaded = probe(terminal)
            assert shaded[0] == before[0] and shaded[2] == before[2]
            assert "┌" not in terminal.visible(), "命令面板显式使用无外框窗口"
            evidence["dim"] = {
                "before": before,
                "shaded": shaded,
                "screen": terminal.visible(),
            }
            terminal.send("\x1b[19~")  # F8：嵌套详情
            terminal.until(lambda: "提示词与工具快照" in terminal.visible(), "嵌套浮窗")
            assert "┌" in terminal.visible(), "其他浮窗的独立边框保持"
            assert probe(terminal) == shaded, "嵌套浮窗重复暗化"
            terminal.send("\x1b")
            terminal.until(
                lambda: "提示词与工具快照" not in terminal.visible(), "关闭上层"
            )
            assert probe(terminal) == shaded
            terminal.send("\x1b")
            terminal.until(lambda: probe(terminal) == before, "关闭浮窗恢复原颜色/字形")
            terminal.send("\x17i/mo")
            terminal.until(lambda: "/model" in terminal.visible(), "补全候选")
            assert probe(terminal) == before, "Completion不能暗化背景"
            terminal.send("\x1b")
            terminal.until(
                lambda: (
                    "斜杠命令" not in terminal.visible()
                    and "[edit] Builder" in terminal.visible()
                ),
                "候选关闭且编辑焦点恢复后正常退出",
            )
            # 提示行可保留旧前缀文案；显式回收按键前缀后退出。
            terminal.send("\x1b")
            evidence["restored"] = {
                "probe": probe(terminal),
                "screen": terminal.visible(),
            }
            terminal.close()
            snapshot = terminal.snapshot()
            assert not snapshot.get("runs") and not snapshot.get("tasks")
            destination = os.environ.get("MAGUMU_WINDOW_EVIDENCE")
            if destination:
                Path(f"{destination}-{flavor}-{mode}.json").write_text(
                    json.dumps(evidence, ensure_ascii=False, indent=2), encoding="utf-8"
                )
        finally:
            terminal.dispose()


def main():
    for flavor in ("latte", "frappe", "macchiato", "mocha"):
        run_case(flavor, "truecolor")
    run_case("mocha", "256")
    run_case("mocha", "16")
    run_case("mocha", "mono")
    print(
        "PTY PASS: four themes + 256/16/mono, shared separators, bordered float, "
        "nested dim once, close restores, completion no dim, zero Run"
    )


if __name__ == "__main__":
    main()
