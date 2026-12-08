"""隔离的真实应用 HTTP 审计；--run 要求显式冻结 MAGUMU_BIN。"""

import argparse
import hashlib
import json
import os
import re
import select
import signal
import subprocess
import sys
import tempfile
import threading
import time
import traceback
from pathlib import Path

from performance_analysis import analysis_self_test, correlate, summarize
from performance_prefix import self_test
from performance_provider import local_provider, response_frames
from performance_tool import generate
from performance_ui_capture import JournalObserver

SCENARIOS = (
    "normal",
    "multi-run",
    "waiting-long",
    "auto-compress",
    "explicit-compress",
    "boundaries",
)
DEFAULT_OUTPUT = Path("/tmp/magumu-performance-results-20261202/chain")


def write_json(path, value):
    path.write_text(
        json.dumps(value, ensure_ascii=False, indent=2), encoding="utf-8"
    )


def group_members(group):
    members = []
    for path in Path("/proc").glob("[0-9]*/stat"):
        try:
            fields = path.read_text().rsplit(")", 1)[1].split()
            if int(fields[2]) == group:
                members.append(
                    {"pid": int(path.parent.name), "state": fields[0]}
                )
        except (FileNotFoundError, ProcessLookupError, PermissionError):
            continue
    return members


def cleanup_group(process):
    group = (
        process.pid
    )  # Terminal creates an owned session/process group with this PID.
    record = {
        "pgid": group,
        "before": group_members(group),
        "force_kill_sent": False,
    }
    try:
        os.killpg(
            group, signal.SIGKILL
        )  # Also applies after the group leader has exited.
        record["force_kill_sent"] = True
    except ProcessLookupError:
        pass
    process.wait(timeout=3)
    deadline = time.monotonic() + 3
    while time.monotonic() < deadline:
        record["after"] = group_members(group)
        if all(member["state"] == "Z" for member in record["after"]):
            break
        time.sleep(0.01)
    record["status"] = (
        "fail"
        if any(member["state"] != "Z" for member in record["after"])
        else "pass"
    )
    return record


def cleanup_self_test():
    with tempfile.TemporaryDirectory(
        prefix="magumu-chain-cleanup-"
    ) as directory:
        child_pid = Path(directory) / "child.pid"
        script = (
            "import subprocess,sys,pathlib; "
            "p=subprocess.Popen([sys.executable,'-c',"
            "'import time;time.sleep(30)']); "
            "pathlib.Path(sys.argv[1]).write_text(str(p.pid))"
        )
        parent = subprocess.Popen(
            [sys.executable, "-c", script, str(child_pid)],
            start_new_session=True,
        )
        parent.wait(timeout=5)
        assert child_pid.exists() and group_members(parent.pid)
        try:
            raise RuntimeError("injected driver failure after host exit")
        except RuntimeError:
            pass
        finally:
            result = cleanup_group(parent)
        assert result["force_kill_sent"] and result["status"] == "pass", result
        return result


def configuration(provider, scenario, rounds, timeout):
    return {
        "roles": [
            {
                "name": "audit",
                "system_prompt": (
                    "AUDIT_INSTRUCTION_V1 deterministic isolated task runner."
                ),
                "tools": [getattr(provider, "tool_kind", "process.exec")],
                "execute": True,
                "confirm_write": True,
            }
        ],
        "default_model": "audit/main",
        "max_steps": max(128, rounds + 16),
        "summary": {"model": "audit/summary", "fallback": []},
        "historian": {"model": "audit/historian", "fallback": []},
        "compression_timeout_ms": int(timeout * 1000),
        "providers": [
            {
                "name": "audit",
                "adapter": (
                    "openai-responses"
                    if provider.protocol == "responses"
                    else "openai-chat-completions"
                ),
                "endpoint": provider.endpoint,
                "options": {"prompt_cache": {"key_mode": "enabled"}},
                "models": [
                    {
                        "name": name,
                        "model": name,
                        "context_length": (
                            12000
                            if name == "main" and scenario == "auto-compress"
                            else 262144
                        ),
                        "max_output_tokens": 4096 if name == "main" else 8192,
                    }
                    for name in ("main", "summary", "historian")
                ],
            }
        ],
    }


class CapturingJournalObserver(JournalObserver):
    """解析失败时保留同一读取现场，正常路径沿用原增量算法。"""

    def consume(self, chunk):
        pending, count = self.pending, self.record_count
        try:
            super().consume(chunk)
        except ValueError as error:
            raw = (pending + chunk).split(b"\n")[self.record_count - count]
            cause = error.__cause__
            position = getattr(cause, "start", getattr(cause, "pos", 0))
            self.invalid_record = raw
            self.failure_detail = {
                "type": type(cause).__name__,
                "message": str(cause),
                "byte_position": position,
                "nearby_hex": raw[max(0, position - 64) : position + 64].hex(),
                "raw_bytes": len(raw),
                "raw_sha256": hashlib.sha256(raw).hexdigest(),
                "pending_before_bytes": len(pending),
                "pending_before_sha256": hashlib.sha256(pending).hexdigest(),
                "offset": self.offset,
                "identity": self.identity,
                "anchor_hex": self.anchor.hex(),
                "head_hex": self.head.hex(),
            }
            raise

    def read_appended(self, stream):
        try:
            super().read_appended(stream)
        except ValueError:
            detail = getattr(self, "failure_detail", {})
            opened = os.fstat(stream.fileno())
            detail["fd_identity"] = [opened.st_dev, opened.st_ino]
            detail["fd_bytes"] = opened.st_size
            detail["stream_offset"] = stream.tell()
            detail["raw_offset"] = stream.raw.tell()
            try:
                current = self.path.stat()
            except FileNotFoundError:
                detail["path_missing"] = True
            else:
                detail["path_identity"] = [current.st_dev, current.st_ino]
                detail["path_bytes"] = current.st_size
            self.failure_detail = detail
            raise


def create_terminal(root, config):
    from presentation_terminal import Terminal

    class AuditTerminal(Terminal):
        def __init__(self, *args, **kwargs):
            # Provider后台线程与PTY控制线程共用增量偏移及半行缓存。
            self.journal_lock = threading.Lock()
            super().__init__(*args, **kwargs)

        def snapshot(self):
            with self.journal_lock:
                return self._snapshot_locked()

        def _snapshot_locked(self):
            if not hasattr(self, "journal_observer"):
                self.journal_observer = CapturingJournalObserver(self.journal)
            try:
                snapshot = self.journal_observer.snapshot()
            except ValueError:
                observer = self.journal_observer
                write_json(
                    root / "observer-failure.json",
                    getattr(observer, "failure_detail", {}),
                )
                if hasattr(observer, "invalid_record"):
                    (root / "observer-invalid-record.bin").write_bytes(
                        observer.invalid_record
                    )
                raise
            if getattr(self, "track_fs_read", False):
                observations = getattr(self, "tool_state_observations", [])
                known = {(row["call_id"], row["state"]) for row in observations}
                for tool in snapshot.get("tools", []):
                    key = (tool["id"], tool["state"])
                    if key in known:
                        continue
                    observations.append(
                        {
                            "call_id": tool["id"],
                            "run": tool["run"],
                            "state": tool["state"],
                            "first_observed_ns": time.monotonic_ns(),
                        }
                    )
                    known.add(key)
                self.tool_state_observations = observations
            return snapshot

        def pump(self):
            if select.select([self.master], [], [], 0.02)[0]:
                try:
                    data = os.read(self.master, 65536)
                except OSError:
                    return
                with (root / "terminal.raw").open("ab") as output:
                    output.write(data)
                self.stream.feed(data)
                if getattr(self, "track_fs_read", False):
                    visible = self.visible()
                    observations = getattr(self, "ui_tool_observations", {})
                    for call in self.audit_provider.calls:
                        if (
                            call.get("source_marker")
                            and call["source_marker"] in visible
                            and any(
                                call["call_id"] in line and "completed" in line
                                for line in visible.splitlines()
                            )
                        ):
                            observations.setdefault(
                                call["call_id"],
                                {
                                    "first_observed_ns": time.monotonic_ns(),
                                    "evidence": (
                                        "same PTY frame contains exact call "
                                        "completed header and its unique "
                                        "file-content marker"
                                    ),
                                },
                            )
                    self.ui_tool_observations = observations

    return AuditTerminal(root, config)


class Chain:
    def __init__(self, terminal, provider, args, root):
        self.terminal, self.provider, self.args, self.root = (
            terminal,
            provider,
            args,
            root,
        )
        self.commands = []
        self.sequence = 0
        self.active_instruction = (
            "AUDIT_INSTRUCTION_V1 deterministic isolated task runner."
        )
        self.provider.observe = self.publication_snapshot
        self.terminal.audit_provider = provider
        self.terminal.track_fs_read = (
            getattr(provider, "tool_kind", "process.exec") == "fs.read"
        )

    def publication_snapshot(self):
        snapshot = self.terminal.snapshot()
        session = str(self.provider.context.get("session"))
        source = snapshot.get("sessions", {}).get(session, {})
        return {
            "observed_ns": time.monotonic_ns(),
            "session": session,
            "context_revision": source.get("context_revision"),
            "source_messages": [
                {
                    key: message.get(key)
                    for key in ("role", "content", "call_id", "run")
                }
                for message in source.get("messages", [])
            ],
            "summaries": source.get("summaries", []),
            "recovery": source.get("recovery", {}),
        }

    def reload_instruction(self):
        event = self.command("/inspect instructions reload")
        self.wait(
            lambda: "已原子重载：" in self.terminal.visible(),
            "atomic instruction reload publication",
        )
        screen = self.terminal.visible()
        match = re.search(r"已原子重载：\s*(\d+)\s*→\s*(\d+)", screen)
        assert match and int(match[2]) > int(match[1]), screen
        event.update(
            published_ns=time.monotonic_ns(),
            old_generation=int(match[1]),
            new_generation=int(match[2]),
            publication_screen=screen,
        )
        self.terminal.send("\x1b")
        self.wait(
            lambda: "已原子重载：" not in self.terminal.visible(),
            "close instruction inspector",
        )

    def wait(self, predicate, label, timeout=None):
        self.terminal.until(
            predicate,
            label,
            timeout=min(self.args.timeout, timeout or self.args.timeout),
        )

    def trace_command_boundary(self, event, phase):
        """显式取证模式保存边界画面及身份，不参与正式性能采样。"""
        if os.environ.get("MAGUMU_AUDIT_INPUT_TRACE") != "1":
            return
        row = {
            "phase": phase,
            "at_ns": time.monotonic_ns(),
            "command_start_ns": event["start_ns"],
            "scope": "input diagnostics; timings polluted",
        }
        try:
            row["screen"] = self.terminal.visible()
            snapshot = self.terminal.snapshot()
            row["agents"] = [
                {key: agent.get(key) for key in ("id", "session", "current")}
                for agent in snapshot.get("agents", {}).values()
            ]
            row["runs"] = [
                {key: run.get(key) for key in ("id", "state")}
                for run in snapshot.get("runs", {}).values()
            ]
            row["log_bytes"] = (
                (self.root / "log/diagnostic.jsonl").stat().st_size
            )
        except Exception as error:
            # 取证故障单独记录，保留原确认失败及其错误类型。
            row["capture_error"] = repr(error)
        with (self.root / "input-boundaries.jsonl").open("a") as output:
            output.write(json.dumps(row, ensure_ascii=False) + "\n")

    def command(self, text):
        event = {"text": text, "start_ns": time.monotonic_ns()}
        log = self.root / "log/diagnostic.jsonl"
        event["log_offset"] = log.stat().st_size if log.exists() else 0
        self.commands.append(event)
        self.trace_command_boundary(event, "before_submit")
        # 原子粘贴加 Enter 走辅助器的真实编辑器路径。
        # 提交确认依赖实际提交，而非残留的斜杠命令或补全弹窗。
        self.terminal.submit(text)
        event["submitted_ns"] = time.monotonic_ns()
        event["submission_route"] = "atomic bracketed paste plus Enter"
        self.trace_command_boundary(event, "after_submit")
        return event

    def confirm_compress_submission(self, event):
        log = self.root / "log/diagnostic.jsonl"

        def confirmed():
            if not log.exists():
                return False
            with log.open("rb") as source:
                source.seek(event["log_offset"])
                return any(
                    b'"event":"command_confirmed"' in line
                    and b'"command":"Compress"' in line
                    for line in source.read().splitlines()
                )

        deadline = time.monotonic() + 2
        while time.monotonic() < deadline and not confirmed():
            self.terminal.pump()
        if not confirmed():
            # 首次 Enter 可接受斜杠补全并保留编辑器草稿。
            # 确认命令检查点尚未出现后，仅重试一次。
            event["completion_enter_retry_ns"] = time.monotonic_ns()
            self.trace_command_boundary(event, "before_retry_enter")
            self.terminal.send("\r")
            self.trace_command_boundary(event, "after_retry_enter")
        try:
            self.wait(
                confirmed,
                "Compress command checkpoint acknowledgment",
                timeout=5,
            )
        except Exception:
            self.trace_command_boundary(event, "confirmation_failed")
            raise
        self.trace_command_boundary(event, "confirmed")
        event["command_confirmed_ns"] = time.monotonic_ns()

    def agent(self):
        return next(
            iter(self.terminal.snapshot().get("agents", {}).values()), {}
        )

    def task(self, rounds, *, size=256, wait=0, warmup=False):
        self.sequence += 1
        marker = f"{self.root.name}_{self.sequence:03d}"
        before = self.terminal.snapshot()
        agent = next(iter(before["agents"].values()))
        begin = len(self.provider.records)
        self.provider.arm(marker, rounds, self.root, size, wait, warmup)
        self.provider.bind(agent=agent["id"], session=agent["session"])
        event = {
            "text": "AUDIT_TASK_" + marker,
            "start_ns": time.monotonic_ns(),
            "warmup": warmup,
        }
        self.commands.append(event)
        self.terminal.submit(event["text"])

        def completed():
            snapshot = self.terminal.snapshot()
            new_runs = [
                run
                for key, run in snapshot.get("runs", {}).items()
                if key not in before.get("runs", {})
            ]
            failed = [
                run
                for run in new_runs
                if run["state"] in ("Failed", "Cancelled", "Interrupted")
            ]
            if failed or self.provider.errors:
                raise AssertionError(
                    {"runs": failed, "provider_errors": self.provider.errors}
                )
            return (
                bool(new_runs)
                and all(run["state"] == "Completed" for run in new_runs)
                and self.agent().get("current") is None
            )

        self.wait(completed, "real application task completion: " + marker)
        event["end_ns"] = time.monotonic_ns()
        after = self.terminal.snapshot()
        runs = [
            run
            for key, run in after["runs"].items()
            if key not in before.get("runs", {})
        ]
        if len(runs) != 1:
            raise AssertionError(
                {"expected_one_run": [run["id"] for run in runs]}
            )
        for record in self.provider.records[begin:]:
            record["run"] = runs[0]["id"]
        correlate(self.provider.records[begin:], after)
        actual = [
            tool
            for tool in after.get("tools", [])
            if tool["run"] == runs[0]["id"]
        ]
        if len(actual) != rounds or any(
            tool["state"] != "completed" or tool.get("error") for tool in actual
        ):
            raise AssertionError(
                {"expected_tool_rounds": rounds, "observed": actual}
            )
        return self.provider.records[begin:]

    def compress(self, warmup=False):
        agent = self.agent()
        session = str(agent["session"])
        initial = self.terminal.snapshot()["sessions"][session][
            "context_revision"
        ]
        self.provider.bind(
            agent=agent["id"], session=agent["session"], warmup=warmup
        )
        event = self.command("/compress")
        self.confirm_compress_submission(event)
        self.wait(
            lambda: (
                self.terminal.snapshot()
                .get("sessions", {})
                .get(session, {})
                .get("context_revision", initial)
                > initial
            ),
            "historian publication via journal revision",
            timeout=30,
        )
        event["published_ns"] = time.monotonic_ns()

    def clear(self):
        previous = self.agent()["session"]
        event = self.command("/clear")
        # Confirmation is a real editor/modal action, as in pty_run_control.py.
        self.terminal.send("\r")
        self.wait(
            lambda: self.agent().get("session") != previous,
            "clear creates fresh journal session",
        )
        event["end_ns"] = time.monotonic_ns()

    def update_instruction(self, index):
        role = {
            "name": "audit",
            "system_prompt": (
                f"AUDIT_INSTRUCTION_V{index} "
                "deterministic isolated task runner."
            ),
            "tools": ["process.exec"],
            "execute": True,
            "confirm_write": True,
        }
        path = self.root / "role.json"
        write_json(path, role)
        event = self.command("/role " + str(path))
        expected = role["system_prompt"]
        self.wait(
            lambda: any(
                item.get("system_prompt") == expected
                for item in self.terminal.snapshot().get("roles", {}).values()
            ),
            "role update journal publication",
        )
        event["end_ns"] = time.monotonic_ns()
        return expected


def boundary_self_test():
    class Fixture:
        sequence = 0
        session = 1
        active_instruction = "original"

        def __init__(self):
            self.current = self.active_instruction
            self.events = []

        def update_instruction(self, index):
            self.pending = f"replacement-{index}"
            self.events.append("role")
            return self.pending

        def task(self, _rounds, **_options):
            self.sequence += 1
            self.events.append("task:" + self.current)
            return [
                {
                    "json": {"instructions": self.current},
                    "session": self.session,
                    "marker": f"marker-{self.sequence}",
                }
            ]

        def reload_instruction(self):
            self.events.append("reload-published")
            self.current = self.pending

        def clear(self):
            self.events.append("clear")
            self.session += 1

    fixture = Fixture()
    exercise(fixture, "boundaries", 1)
    assert fixture.events[:4] == [
        "role",
        "task:original",
        "reload-published",
        "task:replacement-2",
    ], fixture.events
    return {
        "status": "pass",
        "events": fixture.events,
        "scope": "driver order unit test; real reload awaits frozen binary",
    }


def exercise(chain, scenario, rounds, warmup=False):
    if scenario == "multi-run":
        for count in split_rounds(rounds, 3):
            chain.task(count, warmup=warmup)
        return
    if scenario == "explicit-compress":
        for _ in range(rounds):
            chain.task(
                2, warmup=warmup
            )  # closed_prefix retains the last four messages.
            chain.compress(warmup)
            chain.task(0, warmup=warmup)
            if chain.args.isolate_compression_samples:
                chain.clear()
        return
    if scenario == "boundaries":
        for index in range(rounds):
            expected = chain.update_instruction(chain.sequence + index + 2)
            before_reload = chain.task(0, warmup=warmup)
            wire = json.dumps(before_reload[0]["json"])
            assert (
                chain.active_instruction in wire and expected not in wire
            ), "role publication must preserve frozen instruction body"
            chain.reload_instruction()
            records = chain.task(1, warmup=warmup)
            assert expected in json.dumps(
                records[0]["json"]
            ), "updated instruction absent from actual wire"
            chain.active_instruction = expected
            old_marker = records[0]["marker"]
            chain.clear()
            fresh = chain.task(0, warmup=warmup)
            assert fresh[0]["session"] != records[0]["session"]
            assert old_marker not in json.dumps(
                fresh[0]["json"]
            ), "cleared session leaked old task text"
        return
    chain.task(
        rounds,
        size=(
            25600
            if scenario == "auto-compress"
            else 16384 if scenario == "waiting-long" else 256
        ),
        wait=chain.args.tool_wait if scenario == "waiting-long" else 0,
        warmup=warmup,
    )


def split_rounds(rounds, parts):
    return [
        rounds // parts + (index < rounds % parts)
        for index in range(parts)
        if rounds // parts + (index < rounds % parts)
    ]


def run_scenario(args, scenario):
    root = args.output / args.protocol / scenario
    root.mkdir(parents=True, exist_ok=False)
    generate(root, args.seed)
    terminal = None
    result = {
        "scenario": scenario,
        "status": "fail",
        "protocol": args.protocol,
        "seed": args.seed,
        "started_ns": time.monotonic_ns(),
        "warmup_repetitions": 2,
        "requested_sample_rounds": args.rounds,
        "command": sys.argv,
        "binary": str(args.binary),
        "binary_sha256": args.binary_sha256,
        "measurement_mode": "smoke" if args.smoke else "full",
        "supplier_cache_measured": False,
        "tool_kind": args.tool_kind,
        "compression_session_policy": (
            "fresh per cycle"
            if args.isolate_compression_samples
            else "continued session"
        ),
    }
    with local_provider(
        root / "provider",
        protocol=args.protocol,
        delay=args.provider_wait,
        stream_delay=args.stream_wait,
    ) as provider:
        provider.tool_kind = args.tool_kind
        chain = None
        try:
            terminal = create_terminal(
                root,
                configuration(provider, scenario, args.rounds, args.timeout),
            )
            result["application_command"] = terminal.process.args
            terminal.until(
                lambda: "MAGUMU" in terminal.visible(),
                "application startup",
                timeout=args.timeout,
            )
            chain = Chain(terminal, provider, args, root)
            chain.command("/yolo on --workspace")
            chain.wait(
                lambda: (
                    terminal.snapshot()
                    .get("approval", {})
                    .get("workspace", {})
                    .get("yolo")
                ),
                "isolated workspace tool approval",
            )
            for _ in range(2):
                exercise(
                    chain,
                    scenario,
                    1 if scenario in {"explicit-compress", "boundaries"} else 2,
                    warmup=True,
                )
            exercise(chain, scenario, args.rounds)
            chain.task(
                0
            )  # A real continuation after the last summary/tool boundary.
            terminal.close()
            result["application_exit_code"] = terminal.process.returncode
            result.update(summarize(provider, chain.commands))
            assert not provider.errors, provider.errors
            assert all(
                row["status"] == "pass" for row in result["tools"]
            ), "tool execution/result echo missing"
            assert result["summary_validation"]["status"] == "pass", result[
                "summary_validation"
            ]
            sampled = sum(not row["warmup"] for row in result["tools"])
            assert sampled >= args.rounds, (sampled, args.rounds)
            if scenario in {"auto-compress", "explicit-compress"}:
                purpose = (
                    "summary" if scenario == "auto-compress" else "historian"
                )
                assert any(
                    record["purpose"] == purpose and not record.get("warmup")
                    for record in provider.records
                ), f"real {purpose} route unobserved"
            result["sampled_tool_rounds"] = sampled
            result["status"] = "pass"
        except Exception as error:  # noqa: BLE001 -- 审计边界保留全部失败证据
            result["error"] = repr(error)
            result["traceback"] = traceback.format_exc()
        finally:
            if terminal:
                try:
                    try:
                        snapshot = terminal.snapshot()
                    except (ValueError, OSError) as error:
                        result["status"] = "fail"
                        result["journal_evidence_error"] = {
                            "type": type(error).__name__,
                            "message": str(error),
                        }
                    else:
                        write_json(root / "journal-last.json", snapshot)
                    (root / "screen.txt").write_text(terminal.visible())
                    result["application_observed_exit_code"] = (
                        terminal.process.poll()
                    )
                finally:
                    try:
                        result["process_group_cleanup"] = cleanup_group(
                            terminal.process
                        )
                        if result["process_group_cleanup"]["status"] != "pass":
                            result["status"] = "fail"
                    finally:
                        terminal.dispose()
                result["application_final_exit_code"] = (
                    terminal.process.returncode
                )
                result["partial_journal_reads_skipped"] = getattr(
                    terminal, "partial_journal_reads", 0
                )
                result["tool_state_observations"] = getattr(
                    terminal, "tool_state_observations", []
                )
                result["ui_tool_observations"] = getattr(
                    terminal, "ui_tool_observations", {}
                )
            if chain:
                result["commands"] = chain.commands
                result.update(summarize(provider, chain.commands))
                if result["summary_validation"]["status"] != "pass":
                    result["status"] = "fail"
            result["provider_errors"] = provider.errors
            result["requests"] = [
                {
                    key: value
                    for key, value in record.items()
                    if key not in {"raw", "http", "json"}
                }
                for record in provider.records
            ]
            result["finished_ns"] = time.monotonic_ns()
            write_json(root / "result.json", result)
    return result


def arguments():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--run",
        action="store_true",
        help="run actual application; otherwise prefix/SSE self-test only",
    )
    parser.add_argument(
        "--binary-ready",
        action="store_true",
        help="caller confirms frozen binary and idle Cargo workload",
    )
    parser.add_argument(
        "--protocol", choices=("responses", "chat"), default="responses"
    )
    parser.add_argument(
        "--scenario", choices=("all", *SCENARIOS), default="all"
    )
    parser.add_argument("--rounds", type=int, default=30)
    parser.add_argument(
        "--tool-kind",
        choices=("process.exec", "fs.read"),
        default="process.exec",
    )
    parser.add_argument(
        "--smoke",
        action="store_true",
        help="allow fewer than 30 rounds; labels results as smoke",
    )
    parser.add_argument("--timeout", type=float, default=120)
    parser.add_argument("--provider-wait", type=float, default=0.02)
    parser.add_argument("--stream-wait", type=float, default=0.001)
    parser.add_argument("--tool-wait", type=float, default=0.15)
    parser.add_argument("--seed", type=int, default=20261202)
    parser.add_argument("--output", type=Path, default=DEFAULT_OUTPUT)
    parser.add_argument(
        "--isolate-compression-samples",
        action="store_true",
        help=(
            "fresh journal session for each explicit compression sample; "
            "captures resume before clear"
        ),
    )
    args = parser.parse_args()
    if (
        args.rounds < 1
        or (args.rounds < 30 and not args.smoke)
        or args.timeout <= 0
    ):
        parser.error(
            "rounds >=30 required (or explicit --smoke); "
            "timeout must be positive"
        )
    if min(args.provider_wait, args.stream_wait, args.tool_wait) < 0:
        parser.error("injected waits must be nonnegative")
    return args


def org_fragment(results):
    lines = [
        "* 本地真实应用工具链性能（2026-12-02）",
        "| 场景 | 协议 | 状态 | 工具样本n | p50 ms | p95 ms | p99 ms |",
        "|-",
    ]
    for result in results:
        metric = result.get("metrics", {}).get(
            "output_flush_to_next_request_ms", {}
        )
        lines.append(
            "| "
            + " | ".join(
                str(value)
                for value in (
                    result["scenario"],
                    result["protocol"],
                    result["status"],
                    metric.get("n", 0),
                    metric.get("p50", "NA"),
                    metric.get("p95", "NA"),
                    metric.get("p99", "NA"),
                )
            )
            + " |"
        )
    lines.extend(
        [
            "",
            "分位数采用最近秩；n<100 的 p99 只描述最大附近值。",
            "输入 token 仅按 byte-based 估算；供应商缓存未测量，模拟 cached_tokens 为空。",
            "工具输出 flush 到后续请求包含宿主调度、管道排空与回环传输；显式压缩恢复间隔含夹具提交等待。",
        ]
    )
    return "\n".join(lines) + "\n"


def main():
    args = arguments()
    args.output.mkdir(parents=True, exist_ok=True)
    tests = self_test(args.seed)
    tests["output_correlation"] = analysis_self_test()
    tests["boundary_driver"] = boundary_self_test()
    tests["exception_cleanup"] = cleanup_self_test()
    for protocol in ("chat", "responses"):
        frames = response_frames(protocol, 1, text="done")
        assert json.loads(frames[0])
        assert (
            frames[-1] == b"[DONE]"
            if protocol == "chat"
            else json.loads(frames[0])["type"] == "response.completed"
        )
    write_json(
        args.output / "self-test.json",
        {
            **tests,
            "sse_protocols": ["responses", "chat"],
            "command": sys.argv,
            "exit_code": 0,
        },
    )
    if not args.run:
        print(json.dumps(tests))
        return 0
    binary = os.environ.get("MAGUMU_BIN")
    if not args.binary_ready or not binary or not Path(binary).is_file():
        write_json(
            args.output / "blocked.json",
            {
                "status": "blocked",
                "reason": (
                    "explicit frozen MAGUMU_BIN and --binary-ready required"
                ),
                "command": sys.argv,
                "exit_code": 2,
            },
        )
        return 2
    args.binary = Path(binary).resolve()
    args.binary_sha256 = hashlib.sha256(args.binary.read_bytes()).hexdigest()
    results = []
    for scenario in SCENARIOS if args.scenario == "all" else (args.scenario,):
        print(
            f"WAITING real application {args.protocol}/{scenario}: "
            f"2 warmups + {args.rounds} rounds",
            flush=True,
        )
        try:
            result = run_scenario(args, scenario)
        except Exception as error:  # noqa: BLE001 -- 场景边界记录失败并继续矩阵
            result = {
                "scenario": scenario,
                "protocol": args.protocol,
                "status": "fail",
                "error": repr(error),
                "traceback": traceback.format_exc(),
            }
        results.append(result)
        print(f"{result['status'].upper()} {scenario}", flush=True)
    exit_code = (
        0 if all(result["status"] == "pass" for result in results) else 1
    )
    write_json(
        args.output / f"{args.protocol}-index.json",
        {
            "status": "pass" if exit_code == 0 else "fail",
            "exit_code": exit_code,
            "command": sys.argv,
            "results": results,
            "coverage": {
                name: next(
                    (
                        result["status"]
                        for result in results
                        if result["scenario"] == name
                    ),
                    "untested",
                )
                for name in SCENARIOS
            },
        },
    )
    (args.output / f"{args.protocol}-fragment.org").write_text(
        org_fragment(results)
    )
    return exit_code


if __name__ == "__main__":
    sys.exit(main())
