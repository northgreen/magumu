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

ROOT = Path(__file__).resolve().parents[3]
COMMON = Path(subprocess.check_output([
    "git", "-C", str(ROOT), "rev-parse",
    "--path-format=absolute", "--git-common-dir",
], text=True).strip())
TARGET = Path(os.environ.get("CARGO_TARGET_DIR", COMMON.parent / "target"))
BINARY = Path(os.environ.get("MAGUMU_BIN", TARGET / "debug/magumu"))


class Terminal:
    """隔离配置的真实宿主会话；调用方在finally调用dispose释放进程组与fd。"""

    def __init__(self, root, config, *, extra_args=(), extra_env=None):
        """生成临时配置和白名单环境，启动宿主并保留原始终端属性。"""
        self.root = root
        self.journal = root / "journal.jsonl"
        self.master, self.slave = pty.openpty()
        self.original = termios.tcgetattr(self.slave)
        self.screen = pyte.Screen(160, 60)
        self.stream = pyte.ByteStream(self.screen)
        self.resize(160, 60, notify=False)
        config_path = root / "config.json"
        config_path.write_text(json.dumps(config), encoding="utf-8")
        native_temporary = root / "native-tmp"
        native_temporary.mkdir()
        environment = {
            "PATH": os.environ.get("PATH", os.defpath),
            "HOME": str(root / "home"),
            "XDG_CONFIG_HOME": str(root / "global"),
            "XDG_STATE_HOME": str(root / "state"),
            "XDG_CACHE_HOME": str(root / "cache"),
            # 故障映像也只归本夹具；先等待宿主退出，再由根TempDir回收。
            "TMPDIR": str(native_temporary),
            "TERM": "xterm-256color",
            "COLORTERM": "truecolor",
        }
        environment.update(extra_env or {})

        def child():
            os.setsid()
            fcntl.ioctl(0, termios.TIOCSCTTY, 0)

        self.process = subprocess.Popen(
            [
                str(BINARY),
                "--config",
                str(config_path),
                "--journal",
                str(self.journal),
                "--workspace",
                str(root),
                "--trust-project",
                *(() if "--no-log" in extra_args else (
                    "--log-dir", str(root / "log"), "--log-level", "debug",
                )),
                *extra_args,
            ],
            stdin=self.slave,
            stdout=self.slave,
            stderr=self.slave,
            env=environment,
            preexec_fn=child,
        )

    def resize(self, columns, rows, notify=True):
        """改变内核终端尺寸；通知时还须观察宿主按新宽度实际重绘。"""
        fcntl.ioctl(
            self.master,
            termios.TIOCSWINSZ,
            struct.pack("HHHH", rows, columns, 0, 0),
        )
        self.screen.resize(lines=rows, columns=columns)
        if notify:
            os.killpg(self.process.pid, signal.SIGWINCH)
            # pyte.resize只改变测试端网格；必须观察宿主按新宽度重画后再输入。
            # 连续缩放不能把旧DiagramStart误当成新一帧已经准备完成。
            self.until(
                lambda: self.screen.buffer[rows - 8][columns - 1].data == "─",
                f"宿主已按{columns}列重画窗口边界",
            )

    def visible(self):
        """按VT格投影当前画面，保留宽字空stub，不用历史输出匹配断言。"""
        return "\n".join(
            "".join(
                self.screen.buffer[y][x].data
                for x in range(self.screen.columns)
            )
            for y in range(self.screen.lines)
        )

    def pump(self):
        """有界抽取PTY字节以推进屏幕，不等待业务状态变化。"""
        if select.select([self.master], [], [], 0.04)[0]:
            try:
                self.stream.feed(os.read(self.master, 65536))
            except OSError:
                pass

    def until(self, predicate, label, timeout=15):
        """等待可观测谓词，失败附画面/诊断，可选写到仓库外证据路径。"""
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            self.pump()
            if predicate():
                return
            if self.process.poll() is not None:
                raise AssertionError(
                    (label, self.process.returncode, self.visible())
                )
        log = self.root / "log/diagnostic.jsonl"
        diagnostics = log.read_text()[-20000:] if log.exists() else ""
        destination = os.environ.get("MAGUMU_PRESENTATION_EVIDENCE")
        if destination:
            Path(destination + ".failure.json").write_text(
                json.dumps(
                    {
                        "label": label,
                        "binary": str(BINARY),
                        "screen": self.visible(),
                        "diagnostics": diagnostics,
                        "snapshot": self.snapshot(),
                    },
                    ensure_ascii=False,
                    indent=2,
                ),
                encoding="utf-8",
            )
        raise AssertionError((label, self.visible(), diagnostics))

    def snapshot(self):
        """返回最后可解析Journal记录；不存在或仍无完整记录时返回空字典。"""
        if self.journal.exists():
            for line in reversed(self.journal.read_bytes().splitlines()):
                try:
                    return json.loads(line)
                except json.JSONDecodeError:
                    pass
        return {}

    def send(self, text):
        """通过PTY发送UTF-8输入，不直接调用UI或协调器内部方法。"""
        os.write(self.master, text.encode("utf-8"))

    def submit(self, text):
        """括号粘贴完整命令并按Enter，保留生产编辑器路由。"""
        # 括号粘贴与真实编辑器同路由，避免候选首个Enter只接受命令词。
        self.send("\x1b[200~" + text + "\x1b[201~\r")

    def command(self, text, marker):
        """提交命令并等到当前屏幕出现marker。"""
        self.submit(text)
        self.until(lambda: marker in self.visible(), text)

    def color(self, label):
        """定位实际屏幕标签的首格前景色，未绘制时报告当前画面。"""
        for y in range(self.screen.lines):
            for x in range(self.screen.columns - len(label)):
                if (
                    "".join(
                        self.screen.buffer[y][x + i].data
                        for i in range(len(label))
                    )
                    == label
                ):
                    return self.screen.buffer[y][x].fg
        raise AssertionError((label, self.visible()))

    def close(self):
        """发送正常退出并持续排空PTY，核对退出码与termios恢复。"""
        self.send("\x04")
        deadline = time.monotonic() + 10
        while self.process.poll() is None and time.monotonic() < deadline:
            self.pump()
        assert self.process.poll() == 0, self.visible()
        assert termios.tcgetattr(self.slave) == self.original

    def dispose(self):
        """异常兜底：杀宿主进程组并回收两个PTY描述符，不代替正常退出断言。"""
        if self.process.poll() is None:
            os.killpg(self.process.pid, signal.SIGKILL)
            self.process.wait()
        os.close(self.master)
        os.close(self.slave)
