#!/usr/bin/env python3
"""2026 群协作真实 Linux PTY 回归，需 pyte。

MAGUMU_BIN 可指定 target 外已完整装配的 magumu；服务仅监听回环。
恢复同时观察 Journal 的 Run/请求记录与回环服务器的实际HTTP次数。
"""

import argparse
import errno
import fcntl
import json
import os
from pathlib import Path
import pty
import secrets
import select
import signal
import shutil
import struct
import subprocess
import tempfile
import termios
import time
import unicodedata

import pyte
from model_fixture import scripted_model

ROOT = Path(__file__).resolve().parents[3]
COMMON = Path(subprocess.check_output([
    "git", "-C", str(ROOT), "rev-parse",
    "--path-format=absolute", "--git-common-dir",
], text=True).strip())
BINARY = Path(os.environ.get(
    "MAGUMU_BIN", COMMON.parent / "target/debug/magumu"
))


def snapshot(path):
    """沿 smoke 逐行解析快照；只忽略 JSON 解码失败。"""
    if not path.exists():
        return {}
    for line in reversed(path.read_bytes().splitlines()):
        try:
            return json.loads(line)
        except (json.JSONDecodeError, UnicodeDecodeError):
            continue
    return {}


def request_counts(state):
    runs = state.get("runs", {})
    return len(runs), sum(len(run["requests"]) for run in runs.values())


class Terminal:
    """持有一次真实终端及进程组，全部等待共用整轮截止时间。"""

    def __init__(self, directory, configuration, deadline):
        self.directory = Path(directory)
        self.journal = self.directory / "journal.jsonl"
        self.deadline = deadline
        self.master, self.slave = pty.openpty()
        self.original = termios.tcgetattr(self.slave)
        self.output = bytearray()
        self.screen = pyte.Screen(160, 60)
        self.stream = pyte.ByteStream(self.screen)
        self.process = None
        try:
            fcntl.ioctl(
                self.slave, termios.TIOCSWINSZ,
                struct.pack("HHHH", 60, 160, 0, 0),
            )
            environment = {**os.environ, "TERM": "xterm-256color"}
            environment.pop("MAGUMU_TEST_PANIC", None)
            for key, folder in [
                ("HOME", "home"),
                ("XDG_CONFIG_HOME", "global"),
                ("XDG_STATE_HOME", "state"),
                ("XDG_CACHE_HOME", "cache"),
            ]:
                environment[key] = str(self.directory / folder)
            self.process = subprocess.Popen(
                [
                    str(BINARY),
                    "--config",
                    str(configuration),
                    "--workspace",
                    directory,
                    "--trust-project",
                    "--journal",
                    str(self.journal),
                    "--log-dir",
                    str(self.directory / "logs"),
                ],
                stdin=self.slave,
                stdout=self.slave,
                stderr=self.slave,
                preexec_fn=self.child_setup,
                env=environment,
            )
        except BaseException:
            self.cleanup()
            raise

    @staticmethod
    def child_setup():
        os.setsid()
        fcntl.ioctl(0, termios.TIOCSCTTY, 0)

    def visible(self):
        return "\n".join(
            "".join(self.screen.buffer[y][x].data
                    for x in range(self.screen.columns))
            for y in range(self.screen.lines)
        )

    def pump(self, timeout=0.05):
        ready, _, _ = select.select([self.master], [], [], timeout)
        if not ready:
            return
        try:
            chunk = os.read(self.master, 65536)
        except OSError as error:
            if error.errno != errno.EIO:
                raise
            return
        self.output.extend(chunk)
        self.stream.feed(chunk)

    def state(self):
        state = snapshot(self.journal)
        assert not state.get("tasks"), "普通群消息创建了 Task"
        return state

    def wait(self, predicate, label, timeout=10):
        print("等待：" + label, flush=True)
        deadline = min(self.deadline, time.monotonic() + timeout)
        while time.monotonic() < deadline:
            self.pump()
            if predicate():
                return
            assert self.process.poll() is None, (
                f"进程提前退出：{label}，exit={self.process.returncode}"
            )
        raise AssertionError(
            f"等待超时：{label}，Journal={self.journal}，"
            f"bytes={self.journal.stat().st_size if self.journal.exists() else 0}"
        )

    def send(self, text):
        data = text.encode()
        while data:
            count = os.write(self.master, data)
            data = data[count:]

    def command(self, text):
        self.send(text + "\r")

    def inline_caret(self, value, prefix=None):
        prefix = value if prefix is None else prefix
        width = sum(2 if unicodedata.east_asian_width(c) in "WF" else 1
                    for c in prefix)

        def matches():
            starts = [
                (x, y)
                for y in (self.screen.cursor.y,)
                for x in range(self.screen.columns)
                if self.screen.buffer[y][x].data == value[0]
                and "".join(self.screen.buffer[y][col].data
                            for col in range(x, self.screen.columns)).startswith(value)
            ]
            return (len(starts) == 1
                    and not self.screen.cursor.hidden
                    and (self.screen.cursor.x, self.screen.cursor.y)
                    == (starts[0][0] + width, starts[0][1]))

        self.wait(matches, f"真实光标与字段同行：{value}，前缀={prefix}")
        assert "当前字段" not in self.visible(), "仍有独立当前字段窗口"

    def edit_group_name(self, name):
        self.send(name)
        self.inline_caret(name)
        self.send("\x1b[D")
        self.inline_caret(name, name[:-1])
        self.send("\t")
        self.wait(lambda: "›协调者：" in self.visible(), "Tab 切至协调者")
        self.send("\x1b[Z")
        self.inline_caret(name, name[:-1])
        self.send("\x1b[C")
        self.inline_caret(name)

    def create_group(self, name):
        self.command("/group create")
        self.wait(lambda: "协调者" in self.visible(), "创建群表单")
        self.edit_group_name(name)
        self.send("\t \t\x1b[B \r")

    def mention_second(self):
        self.send("\x07")  # 群 composer 的 Ctrl+g 打开提及选择。
        self.wait(lambda: "成员或成员集合" in self.visible(), "提及成员选择")
        self.send("\x1b[B \r")
        self.wait(lambda: "群消息" in self.visible(), "返回群草稿")

    def input(self, default=False):
        self.send("\x1b")  # 保留群草稿，返回浏览状态。
        self.pump(0.1)
        if default:
            self.send("\x1b1")  # 初始会话的默认 Conversation Window。
            self.pump(0.1)
        self.send("\x17i")

    def ready(self):
        # --trust-project 只批准隔离工作区本次启动，保留生产信任默认值。
        self.wait(
            lambda: (b"\x1b[?1049h" in self.output
                     and "MAGUMU" in self.visible()),
            "真实终端首帧（本次项目信任后）",
            timeout=30,
        )
        self.wait(
            lambda: bool(self.state().get("agents")),
            "Journal 中 Agent 持久就绪",
        )

    def finish(self):
        self.input(default=True)
        self.send("\x04")
        self.wait(lambda: self.process.poll() is not None, "正常退出")
        self.pump()
        assert self.process.returncode == 0, self.process.returncode
        assert termios.tcgetattr(self.slave) == self.original, "termios 改变"
        assert b"\x1b[?1049l" in self.output, "备用屏幕未恢复"
        try:
            os.killpg(self.process.pid, 0)
        except ProcessLookupError:
            return
        raise AssertionError("退出后进程组仍有成员")

    def failure(self):
        with tempfile.NamedTemporaryFile(
            prefix="magumu-collaboration-", suffix=".txt",
            dir="/tmp", delete=False,
        ) as report:
            report.write(self.visible().encode())
            report.write(b"\n--- PTY ---\n" + self.output)
            print("失败画面：" + report.name, flush=True)

    def cleanup(self):
        if self.process is not None:
            try:
                os.killpg(self.process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            self.process.wait(timeout=10)
        os.close(self.master)
        os.close(self.slave)


def group(state):
    groups = state.get("collaboration", {}).get("groups", [])
    assert len(groups) == 1, groups
    return groups[0]


def message(state):
    messages = state.get("collaboration", {}).get("messages", [])
    assert len(messages) == 1, messages
    return messages[0]


def role_source(state, recipient, prefix):
    current = group(state)
    source = {"kind": "Role", "value": {"agent": recipient, "role": "reviewer"}}
    return (
        source in current["automatic_sources"]
        and {"role": "reviewer", "interests": [prefix]}
        in current["automatic_rules"]
        and any(
            member["agent"] == recipient
            and member["explicit"] and member["automatic"]
            for member in current["members"]
        )
    )


def verify_delivery(state, first, second, text):
    record = message(state)
    assert record["text"] == text
    deliveries = record["deliveries"]
    assert len(deliveries) == 1, deliveries
    delivery = deliveries[0]
    assert delivery["agent"] == second["id"]
    assert delivery["session"] == second["session"]
    # 回环模型只执行文件读取，已处理须由显式Ack产生。
    assert delivery["state"]["kind"] == "Inserted", delivery
    origins = [
        origin
        for origin in state["collaboration"]["origins"]
        if origin["message"] == record["id"]
    ]
    assert len(origins) == 1, origins
    origin = origins[0]
    assert origin["session"] == second["session"]
    sessions = state["sessions"]
    received = sessions[str(second["session"])]["messages"]
    assert text in received[origin["ordinal"]]["content"]
    assert (
        sum(item["role"] == "user" and text in item["content"]
            for item in received)
        == 1
    )
    assert all(
        text not in item["content"]
        for item in sessions[str(first["session"])]["messages"]
    )
    run = state["runs"][str(received[origin["ordinal"]]["run"])]
    assert run["agent"] == second["id"] and run["state"] == "Completed"
    assert run["requests"] and run["requests"][0]["model"] == "local/demo"
    assert any(
        tool["run"] == run["id"]
        and tool["name"] == "fs.list"
        and tool["state"] == "completed"
        for tool in state["tools"]
    )


def view(terminal, identifier, recipient, text, message_id):
    terminal.wait(
        lambda: all(
            part in terminal.visible()
            for part in (
                f"#{identifier}",
                text,
                f"#{recipient} 已插入",
                f"#{message_id}",
            )
        ),
        "群消息实际终端画面",
    )


def first_round(terminal, prefix, quick=False):
    terminal.ready()
    initial = terminal.state()
    assert len(initial["agents"]) == 1
    first = next(iter(initial["agents"].values()))
    terminal.command(f"/agent {prefix}-reviewer reviewer")
    terminal.wait(
        lambda: (
            len(terminal.state()["agents"]) == 2
            and f"{prefix}-reviewer" in terminal.visible()
        ),
        "新增协作者实际回执",
    )
    (second,) = [
        agent
        for agent in terminal.state()["agents"].values()
        if agent["id"] != first["id"]
    ]
    assert first["session"] != second["session"]
    terminal.create_group(prefix)
    terminal.wait(
        lambda: len(terminal.state().get("collaboration", {})
                    .get("groups", [])) == 1,
        "创建群持久确认",
    )
    identifier = group(terminal.state())["id"]
    terminal.input(default=True)
    terminal.command(f"/group {identifier}")
    # 群消息与独立草稿同时打开。
    terminal.wait(
        lambda: all(
            part in terminal.visible()
            for part in ("群消息", prefix, f"#{identifier}")
        ),
        "群自有浮窗",
    )
    terminal.send(prefix + "-msg ")
    terminal.inline_caret(prefix + "-msg ")
    terminal.send("\x07")
    terminal.wait(lambda: "成员或成员集合" in terminal.visible(), "提及浮窗保留草稿")
    terminal.send("\x1b")
    terminal.wait(lambda: "成员或成员集合" not in terminal.visible(), "Esc 返回群草稿")
    terminal.inline_caret(prefix + "-msg ")
    terminal.mention_second()
    terminal.send(" ")
    terminal.mention_second()
    text = f"{prefix}-msg @{second['name']} @{second['name']}"
    terminal.send("\r")
    terminal.wait(
        lambda: any(
            delivery["agent"] == second["id"]
            and delivery["state"]["kind"] in {"Inserted", "Processed"}
            for item in terminal.state()["collaboration"]["messages"]
            for delivery in item["deliveries"]
        ),
        "唯一投递进入会话",
    )
    terminal.wait(
        lambda: (
            bool(terminal.state()["runs"])
            and all(
                run["state"] == "Completed"
                for run in terminal.state()["runs"].values()
            )
        ),
        "工具调用及 Run 结束",
    )
    saved = terminal.state()
    verify_delivery(saved, first, second, text)
    message_id = message(saved)["id"]
    view(terminal, identifier, second["id"], text, message_id)
    if quick:
        assert group(saved)["budget"] == {"max_hops": 8, "max_deliveries": 64}
        terminal.finish()
        final = terminal.state()
        verify_delivery(final, first, second, text)
        print("投递 PASS：真实提及、唯一插入、会话来源、工具及 Run 持久确认")
        print("退出 PASS：exit=0、termios还原、备用屏幕退出、进程组回收")
        return final, first, second, text
    terminal.send("\x1b")
    terminal.pump(0.15)
    terminal.send("a")
    terminal.wait(lambda: "›自动角色（多选）：" in terminal.visible(), "自动角色表单")
    terminal.send("\x1b[B \t" + prefix + "\r")
    terminal.wait(
        lambda: role_source(terminal.state(), second["id"], prefix),
        "角色来源与显式成员同时保留",
    )
    terminal.wait(
        lambda: (
            prefix in terminal.visible()
            and f"r{group(terminal.state())['revision']}" in terminal.visible()
        ),
        "角色来源实时渲染",
    )
    terminal.input(default=True)
    terminal.command(f"/group {identifier}")
    view(terminal, identifier, second["id"], text, message_id)
    saved = terminal.state()
    verify_delivery(saved, first, second, text)
    assert group(saved)["budget"] == {"max_hops": 8, "max_deliveries": 64}
    terminal.finish()
    return terminal.state(), first, second, text


def restored_round(
    terminal, saved, first, second, text, prefix, requests, count,
):
    terminal.ready()
    terminal.wait(
        lambda: terminal.state().get("collaboration") == saved["collaboration"],
        "群及投递恢复",
    )
    baseline = request_counts(saved)
    observed_until = time.monotonic() + 0.5
    while time.monotonic() < observed_until:
        assert time.monotonic() < terminal.deadline, "整轮超时"
        terminal.pump()
        current = terminal.state()
        assert request_counts(current) == baseline, "恢复后新增 Run/请求记录"
        assert len(requests) == count, "恢复后产生额外模型HTTP请求"
        assert current["collaboration"] == saved["collaboration"]
        for agent in (first, second):
            key = str(agent["session"])
            assert (
                current["sessions"][key]["messages"]
                == (saved["sessions"][key]["messages"])
            )
    verify_delivery(current, first, second, text)
    assert role_source(current, second["id"], prefix)
    identifier = group(current)["id"]
    terminal.command(f"/group {identifier}")
    view(terminal, identifier, second["id"], text, message(current)["id"])
    terminal.wait(
        lambda: (
            prefix in terminal.visible()
            and f"r{group(current)['revision']}" in terminal.visible()
        ),
        "恢复角色画面",
    )
    terminal.finish()
    assert len(requests) == count, "恢复画面交互产生额外模型HTTP请求"
    print(f"恢复 500ms：Run={baseline[0]}、请求记录={baseline[1]}、"
          f"HTTP请求={count} 保持不变")


def run(quick=False):
    # 使用独立装配目录冻结产物，随后通过真实创建表单验证群能力。
    free = shutil.disk_usage(tempfile.gettempdir()).free
    assert free >= 10 * 1024 ** 3, "临时盘须保留至少10GiB"
    print(f"PTY binary={BINARY}，TMPDIR={tempfile.gettempdir()}，"
          f"free={free // 1024 ** 3}GiB", flush=True)
    deadline = time.monotonic() + 120
    prefix = "协作-" + secrets.token_hex(4)
    with tempfile.TemporaryDirectory(
        prefix="magumu-collaboration-",
    ) as directory:
        requests = []
        with scripted_model(directory, observations=requests) as configuration:
            saved = None
            count = None
            for restoring in ((False,) if quick else (False, True)):
                terminal = Terminal(directory, configuration, deadline)
                try:
                    if restoring:
                        restored_round(
                            terminal, *saved, prefix, requests, count,
                        )
                    else:
                        saved = first_round(terminal, prefix, quick=quick)
                        count = len(requests)
                        assert count > 0, "回环模型未收到真实请求"
                except BaseException:
                    terminal.failure()
                    raise
                finally:
                    terminal.cleanup()
    if quick:
        print("PTY PASS：创建群表单、提及发送、Journal投递、终端还原")
    else:
        print("PTY PASS：群入口、实时视图、唯一投递、恢复及终端还原")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--quick", action="store_true",
                        help="仅验证创建、提及投递及终端还原")
    run(quick=parser.parse_args().quick)
