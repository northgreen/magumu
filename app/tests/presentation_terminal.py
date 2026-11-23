"""展示验收的真实PTY辅助；独立VT屏幕、合成HOME和有界等待"""
import fcntl
import json
import os
from pathlib import Path
import pty
import select
import signal
import struct
import subprocess
import termios
import time

import pyte

ROOT = Path(__file__).resolve().parents[2]
TARGET = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
BINARY = Path(os.environ.get("NEXT_AGENTS_BIN", TARGET / "debug/next-agents"))


class Terminal:
    def __init__(self, root, config):
        self.root = root
        self.journal = root / "journal.jsonl"
        self.master, self.slave = pty.openpty()
        self.original = termios.tcgetattr(self.slave)
        self.screen = pyte.Screen(160, 60)
        self.stream = pyte.ByteStream(self.screen)
        self.resize(160, 60, notify=False)
        config_path = root / "config.json"
        config_path.write_text(json.dumps(config), encoding="utf-8")
        environment = {
            "PATH": os.environ.get("PATH", os.defpath),
            "HOME": str(root / "home"),
            "XDG_CONFIG_HOME": str(root / "global"),
            "XDG_STATE_HOME": str(root / "state"),
            "XDG_CACHE_HOME": str(root / "cache"),
            "TERM": "xterm-256color",
            "COLORTERM": "truecolor",
        }

        def child():
            os.setsid()
            fcntl.ioctl(0, termios.TIOCSCTTY, 0)

        self.process = subprocess.Popen(
            [str(BINARY), "--config", str(config_path),
             "--journal", str(self.journal), "--workspace", str(root),
             "--trust-project", "--log-dir", str(root / "log"),
             "--log-level", "debug"],
            stdin=self.slave, stdout=self.slave, stderr=self.slave,
            env=environment, preexec_fn=child,
        )

    def resize(self, columns, rows, notify=True):
        fcntl.ioctl(self.master, termios.TIOCSWINSZ,
                    struct.pack("HHHH", rows, columns, 0, 0))
        self.screen.resize(lines=rows, columns=columns)
        if notify:
            os.killpg(self.process.pid, signal.SIGWINCH)
            # pyte.resize只改变测试端网格；必须观察宿主按新宽度重画后再输入。
            # 连续缩放不能把旧DiagramStart误当成新一帧已经准备完成。
            self.until(
                lambda: any(self.screen.buffer[y][columns - 1].data == "┘"
                            for y in range(rows)),
                f"宿主已按{columns}列重画窗口边界",
            )

    def visible(self):
        return "\n".join(
            "".join(self.screen.buffer[y][x].data
                    for x in range(self.screen.columns))
            for y in range(self.screen.lines)
        )

    def pump(self):
        if select.select([self.master], [], [], 0.04)[0]:
            try:
                self.stream.feed(os.read(self.master, 65536))
            except OSError:
                pass

    def until(self, predicate, label, timeout=15):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            self.pump()
            if predicate():
                return
            if self.process.poll() is not None:
                raise AssertionError((label, self.process.returncode, self.visible()))
        log = self.root / "log/diagnostic.jsonl"
        diagnostics = log.read_text()[-20000:] if log.exists() else ""
        destination = os.environ.get("NEXT_PRESENTATION_EVIDENCE")
        if destination:
            Path(destination + ".failure.json").write_text(
                json.dumps({"label": label, "binary": str(BINARY),
                            "screen": self.visible(), "diagnostics": diagnostics,
                            "snapshot": self.snapshot()}, ensure_ascii=False, indent=2),
                encoding="utf-8",
            )
        raise AssertionError((label, self.visible(), diagnostics))

    def snapshot(self):
        if self.journal.exists():
            for line in reversed(self.journal.read_bytes().splitlines()):
                try:
                    return json.loads(line)
                except json.JSONDecodeError:
                    pass
        return {}

    def send(self, text):
        os.write(self.master, text.encode("utf-8"))

    def submit(self, text):
        # 括号粘贴与真实编辑器同路由，避免候选首个Enter只接受命令词。
        self.send("\x1b[200~" + text + "\x1b[201~\r")

    def command(self, text, marker):
        self.submit(text)
        self.until(lambda: marker in self.visible(), text)

    def color(self, label):
        for y in range(self.screen.lines):
            for x in range(self.screen.columns - len(label)):
                if "".join(self.screen.buffer[y][x+i].data
                           for i in range(len(label))) == label:
                    return self.screen.buffer[y][x].fg
        raise AssertionError((label, self.visible()))

    def close(self):
        self.send("\x04")
        deadline = time.monotonic() + 10
        while self.process.poll() is None and time.monotonic() < deadline:
            self.pump()
        assert self.process.poll() == 0, self.visible()
        assert termios.tcgetattr(self.slave) == self.original

    def dispose(self):
        if self.process.poll() is None:
            os.killpg(self.process.pid, signal.SIGKILL)
            self.process.wait()
        os.close(self.master)
        os.close(self.slave)
