#!/usr/bin/env python3
"""2026年真实VT回归：参数菜单、Enter、RawTail、Unicode路径和行中编辑"""

import fcntl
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
import time

import pyte
from model_fixture import scripted_model

ROOT = Path(__file__).resolve().parents[3]
COMMON = Path(subprocess.check_output([
    "git", "-C", str(ROOT), "rev-parse",
    "--path-format=absolute", "--git-common-dir",
], text=True).strip())
BINARY = Path(
    os.environ.get(
        "MAGUMU_BIN",
        os.environ.get(
            "MAGUMU_PTY_BINARY", COMMON.parent / "target/debug/magumu"
        ),
    )
)


def main():
    with tempfile.TemporaryDirectory(prefix="magumu-slash-pty-") as temporary, \
            scripted_model(temporary) as configuration:
        root = Path(temporary)
        journal = root / "journal.jsonl"
        for name in ["中文 😀 one.json", "中文 😀 two.json"]:
            (root / name).write_text("{}", encoding="utf-8")
        master, slave = pty.openpty()
        original = termios.tcgetattr(slave)
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 140, 0, 0))
        screen = pyte.Screen(140, 40)
        stream = pyte.ByteStream(screen)

        def child():
            os.setsid()
            fcntl.ioctl(0, termios.TIOCSCTTY, 0)

        environment = {
            **os.environ,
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
                str(configuration),
                "--journal",
                str(journal),
                "--workspace",
                str(root),
                "--no-log",
            ],
            cwd=root,
            env=environment,
            stdin=slave,
            stdout=slave,
            stderr=slave,
            preexec_fn=child,
        )

        def visible():
            return "\n".join(
                "".join(screen.buffer[y][x].data for x in range(screen.columns))
                for y in range(screen.lines)
            )

        def pump(duration=0.04):
            if select.select([master], [], [], duration)[0]:
                try:
                    stream.feed(os.read(master, 65536))
                except OSError:
                    pass

        def until(check, label):
            deadline = time.monotonic() + 12
            while time.monotonic() < deadline:
                pump()
                if check():
                    return
                assert process.poll() is None, (label, process.returncode, visible())
            raise AssertionError((label, visible()))

        def text(value):
            os.write(master, value.encode())

        def pause():
            deadline = time.monotonic() + 0.25
            while time.monotonic() < deadline:
                pump()

        def snapshot():
            if journal.exists():
                for line in reversed(journal.read_bytes().splitlines()):
                    try:
                        return json.loads(line)
                    except (json.JSONDecodeError, UnicodeDecodeError):
                        pass
            return {}

        def clear():
            text("\x03")
            pause()

        try:
            until(lambda: "Builder" in visible(), "初始agent")
            # 子序列命中有真实样式；Enter只写规范名称，保持零模型请求。
            text("/mdl")
            until(lambda: "/model" in visible(), "模糊命令候选")
            assert any(
                cell.underscore and cell.bold
                for row in screen.buffer.values()
                for cell in row.values()
            ), "命中字符须有粗体下划线"
            text("\r")
            until(lambda: "/model " in visible(), "模糊命令只补全规范名称")
            assert not snapshot().get("runs")
            clear()
            text("/model dflt")
            until(lambda: "default" in visible(), "模糊子命令候选")
            text("\t")
            until(lambda: "/model default " in visible(), "子命令规范名称")
            clear()
            # 选中两个命令中的第二条，再输入字符缩减为一条；绘制可能先于Prepare。
            text("/task")
            pause()
            text("\x1b[A")
            pause()
            text("dep")
            pause()
            assert process.poll() is None, ("候选缩减不能令绘制越界", visible())
            until(lambda: "1/1" in visible(), "单候选使用当前列表的选择索引")
            clear()
            text("/yolo on")
            pause()
            text("\r")
            until(
                lambda: any(
                    settings.get("yolo") is True
                    for settings in snapshot()
                    .get("approval", {})
                    .get("agents", {})
                    .values()
                ),
                "默认没有主动选择，第一次Enter正常提交",
            )
            text("/yolo o")
            pause()
            text("\x1b[B\r")
            until(lambda: "/yolo off " in visible(), "方向键激活后Enter只填入")
            assert any(
                settings.get("yolo") is True
                for settings in snapshot()["approval"]["agents"].values()
            )
            clear()
            text("/model local/de")
            until(lambda: "模型" in visible() and "demo" in visible(), "模型目录候选")
            pause()
            text("\t")
            until(lambda: "/model local/demo " in visible(), "Tab接受模型值")
            clear()
            text("/theme select mo")
            until(lambda: "主题目录" in visible(), "主题自有目录")
            text("\t")
            until(lambda: "/theme select mocha " in visible(), "主题值补全")
            clear()
            text('/role "中文 😀 ')
            until(lambda: "two.json" in visible(), "Unicode未闭合引号的多结果")
            text("\x1b[B\x1b[B\t")
            until(
                lambda: '/role "中文 😀 two.json" ' in visible(), "路径接受并闭合引号"
            )
            clear()
            text("/yolo o --workspace")
            # 光标回到o之后，不能替换后面的--workspace。
            text("\x1b[D" * len(" --workspace"))
            pause()
            text("\t")
            until(lambda: "/yolo off --workspace" in visible(), "行中参数外字节不变")
            clear()
            pattern = r'^@.*"C:\tmp"  (a b)$'
            text("/approve --workspace add process.exec " + pattern)
            pause()
            text("\r")
            until(
                lambda: bool(
                    snapshot().get("approval", {}).get("workspace", {}).get("rules")
                ),
                "正则命令提交",
            )
            assert snapshot()["approval"]["workspace"]["rules"][0]["pattern"] == pattern
            text("/inspect c")
            pause()
            text("\t")
            until(lambda: "/inspect context " in visible(), "inspect子命令补全")
            clear()
            assert not snapshot().get("runs"), "补全和只读命令不能产生Run"
            assert not snapshot().get("tasks"), "补全不能创建任务"
            text("\x04")
            deadline = time.monotonic() + 10
            while process.poll() is None and time.monotonic() < deadline:
                pump()
            assert process.poll() == 0, visible()
            assert termios.tcgetattr(slave) == original
            print("Slash参数PTY通过：Enter/Tab/行中/多路径/RawTail/零Run/终端恢复")
        finally:
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()
            os.close(master)
            os.close(slave)


if __name__ == "__main__":
    main()
