#!/usr/bin/env python3
"""用临时持久会话验证真实 TUI 的历史滚轮接缝。"""

import argparse
import errno
import fcntl
import json
import os
import pty
import re
import select
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import time
from pathlib import Path

import pyte

APP_TESTS = Path(__file__).resolve().parents[2] / "app" / "tests"
sys.path.insert(0, str(APP_TESTS))
from pty_smoke import read_snapshot, scripted_model  # noqa: E402

SLICE_BYTES = 64 * 1024
LINE_BYTES = 256
SEAM_LINE = SLICE_BYTES // LINE_BYTES
MARKER = re.compile(r"\bHISTORY_LINE_(\d{4})\b")
PAGE_LABELS = (
    "当前为正文片段",
    "正在读取历史页",
    "正在读取相邻历史页",
    "历史页已就绪",
)


def history_fixture():
    lines = []
    compact_glyph = "e\u0301\u0323\u0308"
    for index in range(SEAM_LINE + 64):
        prefix = f"HISTORY_LINE_{index:04d} 中🙂 "
        glyph = "字" if index % 32 == 16 else compact_glyph
        padding = LINE_BYTES - len(prefix.encode()) - len(b"\n")
        count, remainder = divmod(padding, len(glyph.encode()))
        lines.append(prefix + glyph * count + "x" * remainder)
    assert len("\n".join(lines[:SEAM_LINE] + [""]).encode()) == SLICE_BYTES
    return "\n".join(lines)


def marked_rows(frame):
    return [
        (int(marker[1]), row)
        for row, text in enumerate(frame.split("\n"), 1)
        for marker in MARKER.finditer(text)
    ]


def wheel_evidence(before, after, frame, delta):
    positions = dict(after)
    shifts = sorted(
        {row - positions[line] for line, row in before if line in positions}
    )
    numbers = [line for line, _ in after]
    consecutive = numbers == list(range(numbers[0], numbers[-1] + 1))
    gap = None
    if SEAM_LINE - 1 in positions and SEAM_LINE in positions:
        gap = positions[SEAM_LINE] - positions[SEAM_LINE - 1]
    labels = [label for label in PAGE_LABELS if label in frame]
    if 0 not in positions and re.search(r"\bUSER\b", frame):
        labels.append("USER")
    detail = (
        f"lines {before[0][0]}..{before[-1][0]} -> {numbers[0]}..{numbers[-1]}, "
        f"shifts={shifts}, consecutive={consecutive}, seam_gap={gap}, "
        f"labels={labels}"
    )
    valid = shifts == [delta] and consecutive and gap in (None, 1) and not labels
    return gap, detail, valid


def cross_seam(before, delta, wheel):
    direction = "down" if delta > 0 else "up"
    seam = first_violation = None
    for step in range(1, 2 * SEAM_LINE + 1):
        after, frame = wheel(before, delta)
        gap, detail, valid = wheel_evidence(before, after, frame, delta)
        if gap is not None and seam is None:
            seam = detail
        if not valid and first_violation is None:
            first_violation = detail
        crossed = after[0][0] >= SEAM_LINE if delta > 0 else after[-1][0] < SEAM_LINE
        if crossed:
            sample = seam or detail
            print(
                f"PTY wheel {direction} {delta:+d} rows, {step} events: {sample}",
                flush=True,
            )
            failure = first_violation or (None if seam else "seam never visible")
            return after, f"{direction}: {failure}" if failure else None
        before = after
    raise AssertionError(f"wheel {direction} did not cross line {SEAM_LINE}")


def child_setup():
    os.setsid()
    fcntl.ioctl(0, termios.TIOCSCTTY, 0)


def run(binary):
    with tempfile.TemporaryDirectory(prefix="magumu-history-pty-") as name:
        directory = Path(name)
        with scripted_model(name) as configuration:
            settings = json.loads(configuration.read_text())
            settings["providers"][0]["models"][0]["context_length"] = 262144
            configuration.write_text(json.dumps(settings))
            exercise(binary, directory, configuration)


def exercise(binary, directory, configuration):
    journal = directory / "journal.jsonl"
    master, slave = pty.openpty()
    original = termios.tcgetattr(slave)
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 28, 100, 0, 0))
    environment = dict(os.environ)
    environment.update(
        {
            "TERM": "xterm-256color",
            "HOME": str(directory / "home"),
            "XDG_CONFIG_HOME": str(directory / "config"),
            "XDG_STATE_HOME": str(directory / "state"),
            "XDG_CACHE_HOME": str(directory / "cache"),
        }
    )
    process = subprocess.Popen(
        [
            str(binary),
            "--config",
            str(configuration),
            "--workspace",
            str(directory),
            "--trust-project",
            "--journal",
            str(journal),
            "--log-dir",
            str(directory / "logs"),
        ],
        stdin=slave,
        stdout=slave,
        stderr=slave,
        preexec_fn=child_setup,
        cwd=directory,
        env=environment,
    )
    screen = pyte.Screen(100, 28)
    stream = pyte.ByteStream(screen)
    recent = bytearray()

    def pump(timeout=0.02):
        if not select.select([master], [], [], timeout)[0]:
            return False
        try:
            chunk = os.read(master, 65536)
        except OSError as error:
            if error.errno == errno.EIO:
                return False
            raise
        if not chunk:
            return False
        stream.feed(chunk)
        recent.extend(chunk)
        del recent[:-131072]
        return True

    def visible():
        # 宽字符续格允许为空，从实际 VT 单元格复原文字。
        return "\n".join(
            "".join(screen.buffer[y][x].data for x in range(screen.columns))
            for y in range(screen.lines)
        )

    def until(predicate, label, timeout=20):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            pump()
            if predicate():
                return
            if process.poll() is not None:
                raise AssertionError(f"{label}: exited {process.returncode}")
        raise AssertionError(f"{label}: timeout\n{visible()}\npages={pages()[-4:]}")

    def send(text):
        data = memoryview(text.encode())
        while data:
            if select.select([], [master], [], 0.02)[1]:
                written = os.write(master, data[:4096])
                data = data[written:]
            pump(0)

    def wheel(before, delta):
        button = 65 if delta > 0 else 64
        send(f"\x1b[<{button};60;10M")
        deadline = time.monotonic() + 2
        quiet_interval = 0.01
        while (remaining := deadline - time.monotonic()) > 0:
            if pump(min(quiet_interval, remaining)):
                continue
            frame = visible()
            rows = marked_rows(frame)
            if rows and rows != before:
                return rows, frame
            if process.poll() is not None:
                raise AssertionError(f"wheel {delta:+d}: exited {process.returncode}")
        raise TimeoutError(
            f"wheel {delta:+d}: no marker movement in 2s "
            f"from lines {before[0][0]}..{before[-1][0]}"
        )

    def snapshot():
        return read_snapshot(journal) if journal.with_suffix(".sqlite").exists() else {}

    def messages():
        sessions = snapshot().get("sessions", {})
        return next(iter(sessions.values()), {}).get("messages", [])

    def settled():
        agents = snapshot().get("agents", {})
        return bool(agents) and all(
            agent.get("current") is None for agent in agents.values()
        )

    def events(name):
        path = directory / "logs" / "diagnostic.jsonl"
        if not path.exists():
            return []
        records = []
        for line in path.read_text().splitlines():
            try:
                fields = json.loads(line).get("fields", {})
            except json.JSONDecodeError:
                continue
            if fields.get("event") == name:
                records.append(fields)
        return records

    def pages():
        return events("tui_history_page_ready")

    try:
        until(lambda: "MAGUMU" in visible(), "initial frame")
        send("/model local/demo\r")
        until(
            lambda: any(
                value.get("requested") == "local/demo"
                for value in snapshot().get("model_selections", {}).values()
            ),
            "local fixture model",
        )
        until(
            lambda: "暂无已确认历史" in visible(),
            "new durable session shows an empty history",
        )
        assert not messages(), "fixture must not have committed messages yet"
        assert "MissingSource" not in visible()
        content = history_fixture()
        send("\x1b[200~" + content + "\x1b[201~")
        send("\r")
        until(
            lambda: len(messages()) >= 2 and settled(),
            "large Unicode source committed",
        )
        assert messages()[0]["content"] == content, "persisted fixture changed"
        send("HISTORY_PAGE_TAIL\r")
        until(
            lambda: (
                any(
                    "HISTORY_PAGE_TAIL" in message.get("content", "")
                    for message in messages()
                )
                and settled()
            ),
            "following source committed",
        )
        tail = len(messages()) - 1
        assert messages()[tail]["role"] == "assistant"
        assert "Fixture completed." in messages()[tail]["content"]
        until(
            lambda: bool(pages()) and pages()[-1].get("ordinal") == tail,
            "final assistant page committed without another request",
        )

        def tail_visible():
            frame = visible()
            earlier = frame.find("• journal.sqlite")
            latest = frame.rfind("Fixture completed.")
            return 0 <= earlier < latest and "fixture-list" not in frame

        until(tail_visible, "tail shows the preceding tool result and latest reply")
        send("\x1b[19~")

        def exact_request_visible():
            # Routine refresh omits selection; only the exact read can show a
            # nonempty tool-selection array inside the actual request JSON.
            _, label, body = visible().partition("实际请求快照：")
            return bool(
                label
                and re.search(
                    r'"selection":\s*\{[^\n]*\n[^\n]*"tools":\s*\[\s*(?:│\s*\n[^\n]*│\s*)?\{',
                    body,
                )
            )

        until(exact_request_visible, "F8 reads the exact tool selection")
        send("\x1b")
        until(tail_visible, "conversation restored after closing F8")
        send("\x1b[<0;60;10M\x1b[<0;60;10m")
        send("\x1b[<64;60;10M" * 2)
        until(
            lambda: (
                "TOOL fs.list" in visible()
                and 'path = "."' in visible()
                and "• journal.sqlite" in visible()
                and "fixture-list" not in visible()
            ),
            "tool card shows its name, input and readable result",
        )
        # Select the historical card before verifying its source-bound detail.
        header = next(
            row
            for row, line in enumerate(visible().splitlines(), 1)
            if "TOOL fs.list" in line
        )
        send(f"\x1b[<0;60;{header}M\x1b[<0;60;{header}m")
        send("\x1b[15~")
        until(
            lambda: "工具详情 · fs.list" in visible() and '"entries": [' in visible(),
            "F5 opens the selected historical tool record",
        )
        # The raw section follows the preview below the float's first viewport.
        send("\x1b[<65;60;12M" * 3)
        until(lambda: "完整原始记录" in visible(), "raw record below preview")
        send("\x1b")
        until(lambda: "工具详情 · fs.list" not in visible(), "detail closed")
        count = len(pages())
        send("\x1b[H")
        until(
            lambda: len(pages()) > count and pages()[-1].get("ordinal") == 0,
            "Home indexed seek",
        )
        until(
            lambda: not pump(0.01) and "HISTORY_LINE_0000" in visible(),
            "source head visible",
        )
        errors = []
        try:
            after, down_error = cross_seam(marked_rows(visible()), 3, wheel)
            if down_error:
                errors.append(down_error)
            _, up_error = cross_seam(after, -3, wheel)
            if up_error:
                errors.append(up_error)
        except TimeoutError as error:
            errors.append(str(error))
        observed_pages = pages()
        slices = sorted(
            {
                (page["body_offset"], page["page_bytes"])
                for page in observed_pages
                if page["ordinal"] == 0
            }
        )
        print(f"PTY source slices (offset, bytes): {slices}", flush=True)
        assert (0, SLICE_BYTES) in slices, slices
        assert any(offset == SLICE_BYTES for offset, _ in slices), slices
        assert all(0 <= page["page_bytes"] <= SLICE_BYTES for page in observed_pages)
        count = len(pages())
        send("\x1b[F")
        until(
            lambda: len(pages()) > count and pages()[-1].get("ordinal") == tail,
            "End indexed seek",
        )
        until(tail_visible, "source tail and preceding prompt visible")
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 35, 120, 0, 0))
        screen.resize(lines=35, columns=120)
        os.kill(process.pid, signal.SIGWINCH)
        until(lambda: "Fixture completed." in visible(), "tail retained on resize")
        closed = len(events("tui_window_closed"))
        send("\x17c")
        until(lambda: len(events("tui_window_closed")) == closed + 1, "window closed")
        send("\x04")
        deadline = time.monotonic() + 20
        # 退出帧和备用屏幕恢复序列可能分别留在 PTY 队列里。
        while process.poll() is None and time.monotonic() < deadline:
            pump()
        while pump(0):
            pass
        assert process.returncode == 0, recent[-2000:]
        assert termios.tcgetattr(slave) == original
        assert b"\x1b[?1049l" in recent
        assert not errors, "history wheel seam:\n" + "\n".join(errors)
        print(
            "PTY PASS: continuous Unicode history, Home/End, recent tool result, "
            "exact request details, resize, window retirement and terminal restoration"
        )
    finally:
        if process.poll() is None:
            os.killpg(process.pid, signal.SIGKILL)
            process.wait(timeout=5)
        os.close(master)
        os.close(slave)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--binary", required=True, type=Path)
    arguments = parser.parse_args()
    binary = arguments.binary.resolve(strict=True)
    run(binary)
