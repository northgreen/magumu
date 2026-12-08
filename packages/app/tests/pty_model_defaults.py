#!/usr/bin/env python3
"""2026：真实VT验证/model default查询、修改、新agent默认和零生成。"""

import json
import os
import subprocess
from pathlib import Path
import tempfile
from fixtures.semantic_pty_support import Terminal

ROOT = Path(__file__).resolve().parents[3]
COMMON = Path(subprocess.check_output([
    "git", "-C", str(ROOT), "rev-parse",
    "--path-format=absolute", "--git-common-dir",
], text=True).strip())
BINARY = Path(os.environ.get(
    "MAGUMU_BIN", COMMON.parent / "target/debug/magumu"
))


def main():
    with tempfile.TemporaryDirectory(prefix="magumu-model-default-pty-") as temporary:
        root = Path(temporary)
        project = root / "project"
        (project / ".git").mkdir(parents=True)
        config = {
            "default_model": "alpha/two",
            "roles": [{"name": "fixture", "system_prompt": "fixture", "tools": []}],
            "providers": [
                {
                    "name": name,
                    "adapter": "openai-chat-completions",
                    "endpoint": "http://127.0.0.1:9/generate",
                    "models": [{"model": model, "context_length": 32768}],
                }
                for name, model in [("zeta", "org/one"), ("alpha", "two")]
            ],
        }
        terminal = Terminal(root, project, BINARY, config)
        original = (root / "config.json").read_bytes()

        def submit(text):
            terminal.send("\x1b[200~" + text + "\x1b[201~")
            terminal.until(
                lambda: text.strip() in terminal.visible()
                and "斜杠命令" in terminal.visible(),
                "模型命令候选可见",
            )
            terminal.send("\x1b")
            terminal.until(
                lambda: "斜杠命令" not in terminal.visible(),
                "Esc只关闭候选并保留原草稿",
            )
            terminal.send("\r")

        try:
            terminal.until(
                lambda: terminal.snapshot() and terminal.snapshot()["agents"],
                "首个agent发布",
            )
            first = next(iter(terminal.snapshot()["agents"]))
            assert terminal.snapshot()["agents"][first]["model"] == "alpha/two"
            submit("/model default ")
            terminal.wait_text("默认模型：alpha/two")
            terminal.wait_text("configuration")
            submit("/model default zeta/org/one")
            terminal.until(
                lambda: terminal.snapshot()["default_model"] == "zeta/org/one",
                "运行时默认发布",
            )
            assert terminal.snapshot()["agents"][first]["model"] == "alpha/two"
            submit("/model default ")
            terminal.wait_text("默认模型：zeta/org/one")
            terminal.wait_text("runtime")
            submit("/agent Future fixture")
            terminal.until(
                lambda: len(terminal.snapshot()["agents"]) == 2, "新agent使用运行时默认"
            )
            future = next(
                agent
                for agent in terminal.snapshot()["agents"].values()
                if agent["name"] == "Future"
            )
            assert future["model"] == "zeta/org/one"
            assert not terminal.snapshot()["runs"]
            assert not terminal.snapshot()["tasks"]
            assert (root / "config.json").read_bytes() == original
            terminal.close()
            print("PTY默认查询/来源/未来选择/零Run/配置原样通过")
        finally:
            terminal.dispose()
        empty = root / "empty"
        empty.mkdir()
        terminal = Terminal(
            empty,
            project,
            BINARY,
            {
                "roles": [{"name": "fixture", "system_prompt": "fixture", "tools": []}],
                "providers": [],
            },
        )
        try:
            terminal.wait_text("尚无可用模型")
            terminal.submit("generation requires configured model")
            terminal.until(
                lambda: terminal.snapshot()
                and any(
                    turn["state"] == "Failed"
                    for turn in terminal.snapshot()["turns"].values()
                ),
                "无模型生成明确失败",
            )
            assert not terminal.snapshot()["runs"]
            assert not terminal.snapshot()["tasks"]
            terminal.wait_text("NoAvailableModel")
            terminal.close()
            print("PTY无模型配置引导/显式失败/零Run通过")
        finally:
            terminal.dispose()


if __name__ == "__main__":
    main()
