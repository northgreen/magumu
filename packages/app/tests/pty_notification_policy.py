#!/usr/bin/env python3
"""2026 real Linux PTY notification regression; requires pyte and an assembled binary."""

import argparse
import json
import os
import secrets
import shutil
import sys
import tempfile
import time
from contextlib import contextmanager
from pathlib import Path

import pty_collaboration
from model_fixture import scripted_model


class NotificationTerminal(pty_collaboration.Terminal):
    def __init__(self, *args):
        self.showing_history = False
        self.checked_screens = 0
        super().__init__(*args)

    def pump(self, timeout=0.05):
        super().pump(timeout)
        self.checked_screens += 1
        if not self.showing_history:
            assert "Confirmed #" not in self.visible(), "Confirmed appeared in the UI"

    def settle(self, seconds=0.4):
        until = min(self.deadline, time.monotonic() + seconds)
        while time.monotonic() < until:
            self.pump()
            assert self.process.poll() is None, "Application exited during observation"
        assert time.monotonic() < self.deadline, "PTY round deadline exceeded"

    def command(self, text):
        self.send(text + " ")
        self.settle(0.25)
        self.send("\r")


@contextmanager
def notification_recorder(directory):
    folder = Path(directory) / "notification-bin"
    folder.mkdir()
    records = Path(directory) / "desktop-argv.jsonl"
    for command in ("notify-send", "gdbus"):
        script = folder / command
        script.write_text(
            f"#!{sys.executable}\n"
            "import json, os, sys\n"
            f"fd = os.open({str(records)!r}, os.O_WRONLY | os.O_CREAT | os.O_APPEND, 0o600)\n"
            "os.write(fd, (json.dumps({'command': os.path.basename(sys.argv[0]), "
            "'argv': sys.argv[1:]}) + '\\n').encode())\n"
            "os.close(fd)\n"
            "if os.path.basename(sys.argv[0]) == 'notify-send':\n"
            "    print(os.getpid(), flush=True)\n"
        )
        script.chmod(0o700)
    original = {
        key: os.environ.get(key) for key in ("PATH", "DBUS_SESSION_BUS_ADDRESS")
    }
    os.environ["PATH"] = str(folder) + os.pathsep + os.environ.get("PATH", "")
    os.environ["DBUS_SESSION_BUS_ADDRESS"] = f"unix:path={directory}/absent-session-bus"
    try:
        yield records
    finally:
        for key, value in original.items():
            if value is None:
                os.environ.pop(key, None)
            else:
                os.environ[key] = value


def desktop_calls(records):
    if not records.exists():
        return []
    entries = [json.loads(line) for line in records.read_text().splitlines()]
    for entry in entries:
        if entry["command"] == "notify-send":
            entry["kind"] = "send"
            continue
        assert entry["command"] == "gdbus", entry
        argv = entry["argv"]
        assert "--method" in argv, entry
        method = argv[argv.index("--method") + 1]
        assert method in (
            "org.freedesktop.Notifications.Notify",
            "org.freedesktop.Notifications.CloseNotification",
        ), entry
        entry["kind"] = "send" if method.endswith(".Notify") else "close"
    return entries


def deliveries(records):
    return [
        entry["argv"] for entry in desktop_calls(records) if entry["kind"] == "send"
    ]


def verify_shutdown(terminal, records):
    before = len(desktop_calls(records))
    terminal.finish()
    calls = desktop_calls(records)
    shutdown = calls[before:]
    sends = [entry for entry in shutdown if entry["kind"] == "send"]
    closes = [entry for entry in shutdown if entry["kind"] == "close"]
    assert not sends, f"Shutdown dispatched new OS notifications: {sends}"
    for entry in closes:
        argv = entry["argv"]
        assert "call" in argv and "--session" in argv, entry
        assert "org.freedesktop.Notifications" in argv, entry
        assert int(argv[-1]) > 0, entry
    assert b"\x1b[?1004l" in terminal.output, "Focus reporting was not disabled"
    print(
        f"EXIT PASS: sends={len(sends)}, CloseNotification cleanup={len(closes)}",
        flush=True,
    )
    return {"sends": len(sends), "cleanup": len(closes)}


def verify_delivery(terminal, records, before, expected, label):
    if expected:
        terminal.wait(
            lambda: len(deliveries(records)) > before, "OS dispatch: " + label
        )
    terminal.settle()
    observed = deliveries(records)[before:]
    assert bool(observed) == expected, (
        f"{label}: expected OS={expected}, argv={observed}"
    )
    assert all("Confirmed #" not in " ".join(argv) for argv in observed), observed
    for argv in observed:
        assert "--app-name=magumu" in argv and "--" in argv, argv
    print(f"  {label}: OS count={len(observed)} expected={expected}", flush=True)
    return observed


def verify_confirmed(terminal, records, enabled):
    before = len(deliveries(records))
    terminal.command("/yolo " + ("on" if enabled else "off"))
    terminal.wait(
        lambda: any(
            settings.get("yolo") == enabled
            for settings in terminal.state()
            .get("approval", {})
            .get("agents", {})
            .values()
        ),
        "Persisted yolo command receipt",
    )
    verify_delivery(terminal, records, before, False, "Confirmed")
    terminal.showing_history = True
    terminal.command("/messages")
    terminal.wait(
        lambda: any(
            "Debug" in line and "Confirmed #" in line
            for line in terminal.visible().splitlines()
        ),
        "Confirmed retained as Debug history",
    )
    terminal.send("\x1b")
    terminal.wait(
        lambda: (
            "MESSAGES" not in terminal.visible()
            and "Confirmed #" not in terminal.visible()
        ),
        "Close message history and repaint all history cells",
    )
    terminal.showing_history = False
    terminal.settle(0.1)


def verify_info(terminal, records, expected):
    before = len(deliveries(records))
    terminal.command("/thinking")
    terminal.wait(lambda: "推理等级：" in terminal.visible(), "Business Info toast")
    observed = verify_delivery(terminal, records, before, expected, "Info")
    if expected:
        assert any("推理等级：" in " ".join(argv) for argv in observed), observed


def verify_error(terminal, records, expected):
    marker = "invalid-thinking-" + secrets.token_hex(5)
    before = len(deliveries(records))
    terminal.command("/thinking " + marker)
    terminal.wait(
        lambda: "错误：动作失败：command:/thinking" in terminal.visible(),
        "Business Error toast (44-column bubble)",
    )
    observed = verify_delivery(terminal, records, before, expected, "Error")
    if expected:
        assert any("InvalidArguments" in " ".join(argv) for argv in observed), observed
    terminal.showing_history = True
    terminal.command("/messages")
    terminal.wait(
        lambda: any(
            "Error" in line and "[InvalidArguments]" in line
            for line in terminal.visible().splitlines()
        ),
        "Full typed Error retained in history",
    )
    terminal.send("\x1b")
    terminal.wait(
        lambda: (
            "MESSAGES" not in terminal.visible()
            and "Confirmed #" not in terminal.visible()
        ),
        "Close Error history and repaint all history cells",
    )
    terminal.showing_history = False
    terminal.settle(0.1)


def verify_completion(terminal, records, requests, expected):
    before = len(deliveries(records))
    previous = set(terminal.state().get("runs", {}))
    request_count = len(requests)
    terminal.command("notification-run-" + secrets.token_hex(6))
    terminal.wait(lambda: len(requests) > request_count, "Local SSE request")
    terminal.wait(
        lambda: any(
            identifier not in previous
            and run.get("text")
            and run.get("state") == "Completed"
            for identifier, run in terminal.state().get("runs", {}).items()
        ),
        "SSE run completed with real response text",
        timeout=20,
    )
    terminal.wait(
        lambda: "Fixture completed." in terminal.visible(), "Rendered SSE response"
    )
    observed = verify_delivery(
        terminal, records, before, expected, "Model message/completion"
    )
    if expected:
        assert any("消息 #" in " ".join(argv) for argv in observed), observed


def apply_policy(configuration, field, mode):
    value = json.loads(configuration.read_text())
    target = value
    parts = field.split(".")
    for part in parts[:-1]:
        target = target.setdefault(part, {})
    target[parts[-1]] = mode
    configuration.write_text(json.dumps(value))


def policy_round(mode, field, timeout, evidence_root):
    with tempfile.TemporaryDirectory(prefix=f"magumu-notify-{mode}-") as directory:
        requests = []
        with scripted_model(directory, observations=requests) as configuration:
            apply_policy(configuration, field, mode)
            with notification_recorder(directory) as records:
                terminal = NotificationTerminal(
                    directory, configuration, time.monotonic() + timeout
                )
            try:
                terminal.ready()
                terminal.wait(
                    lambda: b"\x1b[?1004h" in terminal.output,
                    "Terminal focus reporting enabled",
                )
                terminal.settle()
                groups = []
                for focused in (True, False, True):
                    group_before = len(deliveries(records))
                    requests_before = len(requests)
                    terminal.send("\x1b[I" if focused else "\x1b[O")
                    terminal.settle(0.15)
                    expected = mode == "always" or (mode == "unfocused" and not focused)
                    print(
                        f"Checking mode={mode}, focused={focused}, OS={expected}",
                        flush=True,
                    )
                    verify_confirmed(terminal, records, enabled=False)
                    verify_confirmed(terminal, records, enabled=True)
                    verify_info(terminal, records, expected)
                    verify_error(terminal, records, expected)
                    verify_completion(terminal, records, requests, expected)
                    groups.append(
                        {
                            "focused": focused,
                            "sends": len(deliveries(records)) - group_before,
                            "sse_requests": len(requests) - requests_before,
                        }
                    )
                    print(
                        f"GROUP PASS mode={mode}, focused={focused}, "
                        f"OS count={len(deliveries(records)) - group_before}, "
                        f"SSE requests={len(requests)}",
                        flush=True,
                    )
                assert all(
                    "Confirmed #" not in " ".join(argv) for argv in deliveries(records)
                )
                shutdown = verify_shutdown(terminal, records)
                assert all(
                    "Confirmed #" not in " ".join(argv) for argv in deliveries(records)
                )
                if mode == "never":
                    assert not deliveries(records), (
                        "never mode dispatched an OS notification"
                    )
                evidence = evidence_root / mode
                shutil.copytree(directory, evidence)
                (evidence / "pty.raw").write_bytes(terminal.output)
                (evidence / "screen.txt").write_text(terminal.visible())
                summary = {
                    "mode": mode,
                    "binary": str(pty_collaboration.BINARY),
                    "groups": groups,
                    "shutdown": shutdown,
                    "total_sends": len(deliveries(records)),
                    "total_cleanup": sum(
                        call["kind"] == "close" for call in desktop_calls(records)
                    ),
                    "checked_screens": terminal.checked_screens,
                }
                (evidence / "success-summary.json").write_text(
                    json.dumps(summary, indent=2)
                )
                print("Success evidence: " + str(evidence), flush=True)
                print(
                    f"PASS {mode}: {len(deliveries(records))} OS deliveries, "
                    f"{terminal.checked_screens} checked screens",
                    flush=True,
                )
            except BaseException:
                terminal.failure()
                evidence = tempfile.mkdtemp(prefix=f"magumu-notify-failure-{mode}-")
                shutil.copytree(directory, evidence, dirs_exist_ok=True)
                print("Preserved failure evidence: " + evidence, flush=True)
                print(
                    "Recorded OS argv: "
                    + json.dumps(deliveries(records), ensure_ascii=False),
                    flush=True,
                )
                raise
            finally:
                terminal.cleanup()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--bin",
        type=Path,
        default=pty_collaboration.BINARY,
        help="Path to an assembled magumu binary (or MAGUMU_BIN)",
    )
    parser.add_argument(
        "--policy-field",
        default="notifications.desktop",
        help="Writer-confirmed configuration field (default: notifications.desktop)",
    )
    parser.add_argument(
        "--mode",
        choices=("always", "never", "unfocused"),
        action="append",
        help="Run selected modes; default: all three",
    )
    parser.add_argument(
        "--timeout",
        type=float,
        default=120,
        help="Deadline in seconds per mode (default: 120)",
    )
    args = parser.parse_args()
    if not args.bin.is_file() or not os.access(args.bin, os.X_OK):
        parser.error(f"Binary is missing or not executable: {args.bin}")
    if args.timeout <= 0 or any(not part for part in args.policy_field.split(".")):
        parser.error(
            "A positive timeout and a nonempty dotted configuration field are required"
        )
    if sys.platform != "linux":
        parser.error("This notification backend regression requires Linux")
    pty_collaboration.BINARY = args.bin.resolve()
    evidence_root = Path(tempfile.mkdtemp(prefix="magumu-notify-success-"))
    print("Evidence directory: " + str(evidence_root), flush=True)
    for mode in args.mode or ("always", "never", "unfocused"):
        policy_round(mode, args.policy_field, args.timeout, evidence_root)
    print(
        "PTY PASS: Confirmed Debug history, business toasts, OS policy and focus lifecycle"
    )


if __name__ == "__main__":
    main()
