#!/usr/bin/env python3
"""真实Linux PTY回归：粘贴、派发、缩放、取消及正常/panic终端恢复。
先构建 cargo build -p magumu，再运行 python3 packages/app/tests/pty_smoke.py
"""

import errno
import fcntl
import json
import os
from pathlib import Path
import pty
import re
import secrets
import pyte
import select
import signal
import struct
import subprocess
import tempfile
import termios
import time
from model_fixture import scripted_model
from journal_snapshot import read_snapshot

ROOT = Path(__file__).resolve().parents[3]
TARGET = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
BINARY = Path(os.environ.get("MAGUMU_BIN", TARGET / "debug/magumu"))


def review_visible(lines, task):
    """绑定选中节点及其详情，分别核对状态、修订和真实结果摘要。"""
    header = rf"▸ #{task['id']} {re.escape(task['title'])}[ │]*$"
    start = next((i for i, line in enumerate(lines) if re.search(header, line)), None)
    if start is None or not task.get("result"):
        return False
    end = next(
        (i for i in range(start + 1, len(lines)) if re.search(r"[▸●] #\d+ ", lines[i])),
        len(lines),
    )
    details = "\n".join(lines[start:end])
    summary = " ".join(task["result"].split())[:32].rstrip()
    return (
        "待审查 ·" in details
        and re.search(rf"修订 v{task['revision']}\s*·", details) is not None
        and f"结果：{summary}" in details
    )


def verify_review_projection():
    """随机身份覆盖分行投影、过期修订与其他节点结果混入。"""
    for _ in range(24):
        task = {
            "id": secrets.randbelow(1_000_000) + 1,
            "title": secrets.token_hex(6),
            "revision": secrets.randbelow(100) + 1,
            "result": secrets.token_hex(24),
        }
        lines = [
            f"▸ #{task['id']} {task['title']}",
            "待审查 · Builder",
            f"修订 v{task['revision']} · 父任务 None",
            f"结果：{task['result']}",
        ]
        assert review_visible(lines, task)
        for key in ("id", "title", "revision", "result"):
            changed = {**task, key: "9" + str(task[key])}
            assert not review_visible(lines, changed), key
        assert not review_visible([lines[0], *lines[2:]], task)
        other = f"● #{task['id'] + 1} other"
        assert not review_visible([*lines[:3], other, lines[3]], task)
        assert not review_visible([lines[0] + " extra", *lines[1:]], task)
        assert not review_visible([other, lines[3], *lines[:3]], task)


def run(panic=False):
    """每轮独立临时Journal/日志，比较原始termios并在finally回收进程与fd。"""
    with (
        tempfile.TemporaryDirectory(prefix="magumu-pty-") as directory,
        scripted_model(directory) as configuration,
    ):
        journal = Path(directory) / "journal.jsonl"
        master, slave = pty.openpty()
        original = termios.tcgetattr(slave)
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 28, 100, 0, 0))

        def child_setup():
            os.setsid()
            fcntl.ioctl(0, termios.TIOCSCTTY, 0)

        process = subprocess.Popen(
            [
                str(BINARY),
                "--config",
                str(configuration),
                "--workspace",
                directory,
                "--trust-project",
                "--journal",
                str(journal),
                "--log-level",
                "debug",
                "--log-dir",
                str(Path(directory) / "logs"),
            ],
            stdin=slave,
            stdout=slave,
            stderr=slave,
            preexec_fn=child_setup,
            env={
                **os.environ,
                "TERM": "xterm-256color",
                "HOME": str(Path(directory) / "home"),
                "XDG_CONFIG_HOME": str(Path(directory) / "global"),
                "XDG_STATE_HOME": str(Path(directory) / "state"),
                "XDG_CACHE_HOME": str(Path(directory) / "cache"),
                **({"MAGUMU_TEST_PANIC": "1"} if panic else {}),
            },
        )
        output = bytearray()
        screen = pyte.Screen(100, 28)
        stream = pyte.ByteStream(screen)

        def visible_output():
            return "\n".join(
                "".join(screen.buffer[y][x].data for x in range(screen.columns))
                for y in range(screen.lines)
            ).encode()

        def view_events():
            path = Path(directory) / "logs/diagnostic.jsonl"
            if not path.exists():
                return []
            records = []
            for line in path.read_bytes().splitlines():
                try:
                    fields = json.loads(line).get("fields", {})
                    if fields.get("event") == "tui_view_selected":
                        records.append(fields)
                except json.JSONDecodeError:
                    pass
            return records

        def pump(timeout=0.05):
            """同时保留原始转义字节与VT画面，终端关闭的EIO仅作为EOF。"""
            ready, _, _ = select.select([master], [], [], timeout)
            if ready:
                try:
                    chunk = os.read(master, 65536)
                    output.extend(chunk)
                    stream.feed(chunk)
                except OSError as error:
                    if error.errno != errno.EIO:
                        raise

        def snapshot():
            """使用单个只读事务观测真实持久根。"""
            if not journal.with_suffix(".sqlite").exists():
                return {}
            return read_snapshot(journal)

        def until(predicate, label, timeout=8):
            """只等待实际条件，子进程退出或超时立即报告观测输出。"""
            deadline = time.monotonic() + timeout
            while time.monotonic() < deadline:
                pump()
                if predicate():
                    return
                if process.poll() is not None:
                    raise AssertionError(f"exited during {label}: {output[-2000:]!r}")
            raise AssertionError(f"timeout during {label}: {output[-2000:]!r}")

        def send(text):
            os.write(master, text.encode())

        try:
            if panic:
                # panic注入点在首帧后，异步正文尚未就绪时首帧可只有窗口边框。
                until(lambda: b"\x1b[?1049h" in output, "entered alternate screen")
                process.wait(timeout=8)
                for _ in range(3):
                    pump()
                assert process.returncode != 0
                assert termios.tcgetattr(slave) == original, (
                    "panic left terminal in raw mode"
                )
                assert b"\x1b[?1049l" in output, "panic did not restore screen"
                logs = [
                    json.loads(line)
                    for line in (Path(directory) / "logs/diagnostic.jsonl")
                    .read_text()
                    .splitlines()
                ]
                assert any(line["fields"].get("event") == "panic" for line in logs), (
                    "panic diagnostic not flushed"
                )
                print("PTY PASS: panic restores terminal flags and alternate screen")
                return
            until(lambda: b"MAGUMU" in output, "first frame")
            # 命令候选只填入，不执行；模型别名参数输入后才提交
            output.clear()
            send("/mo")
            until(
                lambda: (
                    "斜杠命令".encode() in visible_output()
                    and b"/model" in visible_output()
                    and "模型别名".encode() in visible_output()
                ),
                "slash command suggestions",
            )
            assert not snapshot().get("tasks"), "suggestions submitted a task"
            assert not snapshot().get("turns"), "suggestions submitted a turn"
            send("\r")
            for _ in range(3):
                pump()
            assert not snapshot().get("tasks"), "candidate acceptance executed a task"
            assert not snapshot().get("turns"), "candidate executed a turn"
            output.clear()
            send("local/demo\r")
            until(
                lambda: (
                    any(
                        value.get("requested") == "local/demo"
                        for value in snapshot().get("model_selections", {}).values()
                    )
                    and b"local/demo" in visible_output()
                ),
                "completed model command and visible model identity",
            )
            assert not snapshot().get("tasks"), "model command became a task"
            assert not snapshot().get("turns"), "model command became a turn"
            send("/agent Auditor reviewer\r")
            until(lambda: len(snapshot().get("agents", {})) == 2, "second agent")
            selected_window = None
            selected_tab = None
            for digit, view, marker in [
                ("3", "Inbox", b"Inbox"),
                ("4", "Components", b"Runtime"),
                ("1", "Agents", "会话".encode()),
            ]:
                output.clear()
                count = len(view_events())
                send("\x1b" + digit)
                until(
                    lambda: len(view_events()) > count and marker in visible_output(),
                    "Alt+" + digit + " view",
                )
                selected = view_events()[-1]
                assert selected["view"] == view
                if selected_window is None:
                    selected_window = selected["window"]
                    selected_tab = selected["tab"]
                assert selected["window"] == selected_window
                assert selected["tab"] == selected_tab
            send("\x17i")  # 显式聚焦编辑内容，随后粘贴草稿。
            # Bracketed paste must retain literal newline without submitting.
            send("\x1b[200~中文 pasted\nsecond line\x1b[201~")
            for _ in range(5):
                pump()
            assert len(snapshot().get("tasks", {})) == 0, "paste accidentally submitted"
            assert not snapshot().get("turns"), "paste submitted a turn"
            send("\x03")  # clear draft, not quit
            send("/task -- inspect workspace\r")
            until(
                lambda: any(
                    t["state"] == "AwaitingReview"
                    for t in snapshot().get("tasks", {}).values()
                ),
                "tool loop completion",
            )
            assert snapshot()["tools"][0]["state"] == "completed"
            output.clear()
            send("\x1b2")  # Alt+2：任务
            until(lambda: b"Tasks" in visible_output(), "task view")
            task = next(iter(snapshot()["tasks"].values()))
            assert task["title"] == "inspect workspace", task
            assert task["state"] == "AwaitingReview", task
            assert task["result"], task
            # 直接读取终端单元格，按选中节点绑定分行展示的版本和结果。
            until(
                lambda: review_visible(visible_output().decode().splitlines(), task),
                "latest review result visible before acceptance",
            )
            current = snapshot()["tasks"][str(task["id"])]
            assert current["state"] == "AwaitingReview", current
            assert current["revision"] == task["revision"], current
            send(f"/accept {task['id']}\r")
            until(
                lambda: any(
                    t["state"] == "Completed" for t in snapshot()["tasks"].values()
                ),
                "task acceptance",
            )
            accepted = snapshot()["tasks"][str(task["id"])]
            assert accepted["state"] == "Completed", accepted
            assert accepted["revision"] > task["revision"], accepted
            # Small and large resizes must not corrupt state or crash rendering.
            for rows, cols in [(8, 35), (35, 120)]:
                fcntl.ioctl(
                    slave,
                    termios.TIOCSWINSZ,
                    struct.pack("HHHH", rows, cols, 0, 0),
                )
                screen.resize(lines=rows, columns=cols)
                os.kill(process.pid, signal.SIGWINCH)
                for _ in range(5):
                    pump()
            assert process.poll() is None
            # 保持第二轮真实流足够长，避免受管调用变快后在PTY轮询前已完成
            for index in range(24):
                (Path(directory) / f"cancel-evidence-{index}.txt").write_text(
                    "local cancellation fixture"
                )
            send("\x1b1")  # Alt+1：agent
            send("\x17i")
            send("/task -- cancel this run\r")
            until(
                lambda: any(
                    t["state"] == "Running" for t in snapshot()["tasks"].values()
                ),
                "run starts",
            )
            send("\x03")
            until(
                lambda: any(
                    t["state"] == "Cancelled" for t in snapshot()["tasks"].values()
                ),
                "cancel settles",
            )
            send("\x04")
            process.wait(timeout=8)
            pump()
            assert process.returncode == 0, output[-2000:]
            assert termios.tcgetattr(slave) == original, "terminal flags not restored"
            assert b"\x1b[?1049l" in output, "alternate screen not restored"
            logs = [
                json.loads(line)
                for line in (Path(directory) / "logs/diagnostic.jsonl")
                .read_text()
                .splitlines()
            ]
            assert any(line["fields"].get("event") == "app_stopped" for line in logs), (
                "shutdown diagnostic not flushed"
            )
            assembly = [
                row["fields"]
                for row in logs
                if row["fields"].get("event") == "app_entry_assembly"
            ]
            by_entry = {row["frontend"]: row for row in assembly}
            application_id = by_entry["shared"]["application_id"]
            assert application_id
            assert by_entry["tui"]["application_id"] == application_id
            assert by_entry["tui-entry"]["application_id"] == application_id
            assert by_entry["tui-entry-retired"]["application_id"] == application_id
            components = [
                row["fields"]
                for row in logs
                if row["fields"].get("event") == "app_entry_component"
            ]
            active = next(
                row
                for row in components
                if row["frontend"] == "tui-entry"
                and row["name"] == "assembly:app.tui/v1"
            )
            assert active["state"] == "Active", active
            assert all(
                row["component"] != active["component"]
                and row["name"] != active["name"]
                for row in components
                if row["frontend"] == "tui-entry-retired"
            ), "TUI entry is still present in the retired graph"
            assert any(
                row["fields"].get("event") == "app_product_entry_retired"
                and row["fields"].get("profile") == "tui-entry"
                and row["fields"].get("application_id") == application_id
                for row in logs
            ), "TUI entry did not retire in the original Application"
            assert by_entry["tui"]["components"] > by_entry["shared"]["components"]
            assert b'"event":"app_started"' not in output, (
                "diagnostic JSON polluted TUI"
            )
            print(
                "PTY PASS: two agents, Unicode multiline paste, task execution/acceptance, resize, cancellation, clean terminal restoration"
            )
        finally:
            if process.poll() is None:
                process.kill()
                process.wait()
            os.close(master)
            os.close(slave)


if __name__ == "__main__":
    verify_review_projection()
    run()
    run(panic=True)
