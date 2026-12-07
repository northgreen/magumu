#!/usr/bin/env python3
"""2026 群协作真实 Linux PTY 回归，需 pyte。

MAGUMU_BIN 可指定 target 外已完整装配的 magumu；服务仅监听回环。
恢复同时观察 Journal 的 Run/请求记录与回环服务器的实际HTTP次数。
"""

import errno
import fcntl
import json
import os
from pathlib import Path
import pty
import secrets
import select
import signal
import struct
import subprocess
import tempfile
import termios
import time

import pyte
from model_fixture import scripted_model

ROOT = Path(__file__).resolve().parents[2]
BINARY = Path(os.environ.get("MAGUMU_BIN", ROOT / "target/debug/magumu"))


def snapshot(path):
    """沿 smoke 逐行解析快照；只忽略 JSON 解码失败。"""
    if not path.exists():
        return {}
    for line in reversed(path.read_bytes().splitlines()):
        try:
            return json.loads(line)
        except json.JSONDecodeError:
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

    def wait(self, predicate, label):
        print("等待：" + label, flush=True)
        deadline = min(self.deadline, time.monotonic() + 10)
        while time.monotonic() < deadline:
            self.pump()
            if predicate():
                return
            assert self.process.poll() is None, "进程提前退出：" + label
        raise AssertionError("等待超时：" + label)

    def send(self, text):
        data = text.encode()
        while data:
            count = os.write(self.master, data)
            data = data[count:]

    def command(self, text):
        self.send(text + "\r")

    def action(self, kind, **value):
        self.command(
            "/group " + json.dumps(
                {"kind": kind, "value": value}, ensure_ascii=False,
            )
        )

    def input(self, default=False):
        self.send("\x1b")  # 关闭群协作自有浮窗。
        self.pump(0.1)
        if default:
            self.send("\x1b1")  # 初始会话的默认 Conversation Window。
            self.pump(0.1)
        self.send("\x17i")

    def ready(self):
        self.wait(
            lambda: ("MAGUMU" in self.visible()
                     and bool(self.state().get("agents"))),
            "界面及 Agent 就绪",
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
                f"群 {identifier}：",
                text,
                f"接收者 {recipient} ",
                f"消息 {message_id} ",
                "Inserted",
            )
        ),
        "群消息实际终端画面",
    )


def first_round(terminal, prefix):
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
    terminal.action(
        "Create",
        name=prefix,
        coordinator=first["id"],
        members=[second["id"]],
        budget={"max_hops": 8, "max_deliveries": 64},
    )
    terminal.wait(
        lambda: len(terminal.state().get("collaboration", {})
                    .get("groups", [])) == 1,
        "创建群持久确认",
    )
    identifier = group(terminal.state())["id"]
    # 群协作标题与内容同屏，确认命令打开了根持有的独立视图。
    terminal.wait(
        lambda: all(
            part in terminal.visible()
            for part in ("群协作", prefix, f"成员 {second['id']} ")
        ),
        "群自有浮窗",
    )
    terminal.input()
    text = prefix + "-msg"
    mention = {"kind": "Agent", "value": {"agent": second["id"]}}
    terminal.action(
        "Post",
        group=identifier,
        text=text,
        blocks=[],
        mentions=[mention, mention],
        reply_to=None,
    )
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
    terminal.input()
    terminal.action(
        "SetAutomaticRoles",
        group=identifier,
        revision=group(saved)["revision"],
        rules=[{"role": "reviewer", "interests": [prefix]}],
    )
    terminal.wait(
        lambda: role_source(terminal.state(), second["id"], prefix),
        "角色来源与显式成员同时保留",
    )
    terminal.wait(
        lambda: (
            "参与来源：Role" in terminal.visible()
            and "角色兴趣：reviewer" in terminal.visible()
            and prefix in terminal.visible()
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
            "参与来源：Role" in terminal.visible()
            and "角色兴趣：reviewer" in terminal.visible()
        ),
        "恢复角色画面",
    )
    terminal.finish()
    assert len(requests) == count, "恢复画面交互产生额外模型HTTP请求"
    print(f"恢复 500ms：Run={baseline[0]}、请求记录={baseline[1]}、"
          f"HTTP请求={count} 保持不变")


def run():
    deadline = time.monotonic() + 120
    prefix = "collab-" + secrets.token_hex(4)
    with tempfile.TemporaryDirectory(
        prefix="magumu-collaboration-",
    ) as directory:
        requests = []
        with scripted_model(directory, observations=requests) as configuration:
            saved = None
            count = None
            for restoring in (False, True):
                terminal = Terminal(directory, configuration, deadline)
                try:
                    if restoring:
                        restored_round(
                            terminal, *saved, prefix, requests, count,
                        )
                    else:
                        saved = first_round(terminal, prefix)
                        count = len(requests)
                        assert count > 0, "回环模型未收到真实请求"
                except BaseException:
                    terminal.failure()
                    raise
                finally:
                    terminal.cleanup()
    print("PTY PASS：群入口、实时视图、唯一投递、恢复及终端还原")


if __name__ == "__main__":
    run()
