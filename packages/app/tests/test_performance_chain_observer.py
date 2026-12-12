"""链路观察器的合成字节回归，宿主初始化由替身隔离。"""

import json
import random
import tempfile
import threading
import unittest
from uuid import uuid4
from pathlib import Path
from unittest.mock import Mock, patch
from contextlib import nullcontext
from types import SimpleNamespace
from performance_chain import (
    CapturingJournalObserver, Chain, create_terminal, run_scenario,
)


class ChainObserverTest(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.root = Path(self.directory.name)
        with patch("presentation_terminal.Terminal.__init__", lambda *a: None):
            self.terminal = create_terminal(self.root, {})
        self.terminal.journal = self.root / "journal"
        self.terminal.journal_observer = CapturingJournalObserver(
            self.terminal.journal
        )
        # 合成 JSONL 明确装配旧夹具观察器，真实 Terminal 读取 SQLite。
        legacy = patch(
            "presentation_terminal.Terminal.snapshot",
            lambda terminal: terminal.journal_observer.snapshot(),
        )
        legacy.start()
        self.addCleanup(legacy.stop)
        self.terminal.track_fs_read = True

    def test_input_trace_is_opt_in_and_keeps_observed_identity(self):
        chain = Chain.__new__(Chain)
        chain.root = self.root
        chain.terminal = Mock()
        event = {"start_ns": random.randrange(1, 10**12)}
        with patch.dict("os.environ", {}, clear=True):
            chain.trace_command_boundary(event, "before_submit")
        chain.terminal.visible.assert_not_called()
        chain.terminal.snapshot.assert_not_called()
        self.assertFalse((self.root / "input-boundaries.jsonl").exists())
        identity = uuid4().hex
        chain.terminal.visible.return_value = "[edit]"
        chain.terminal.snapshot.return_value = {
            "agents": {identity: {"id": identity, "current": None}},
            "runs": {},
        }
        (self.root / "log").mkdir()
        (self.root / "log/diagnostic.jsonl").write_bytes(b"")
        with patch.dict("os.environ", {"MAGUMU_AUDIT_INPUT_TRACE": "1"}):
            chain.trace_command_boundary(event, "after_submit")
        row = json.loads((self.root / "input-boundaries.jsonl").read_text())
        self.assertEqual(row["command_start_ns"], event["start_ns"])
        self.assertEqual(row["agents"][0]["id"], identity)
        self.assertEqual(row["phase"], "after_submit")
        self.assertIn("timings polluted", row["scope"])

    def test_input_trace_preserves_original_confirmation_failure(self):
        chain = Chain.__new__(Chain)
        chain.root = self.root
        chain.terminal = Mock()
        chain.terminal.visible.return_value = "[edit]"
        chain.terminal.snapshot.side_effect = ValueError("journal failure")
        failure = AssertionError(uuid4().hex)
        chain.wait = Mock(side_effect=failure)
        event = {"start_ns": random.randrange(1, 10**12)}
        with (
            patch.dict("os.environ", {"MAGUMU_AUDIT_INPUT_TRACE": "1"}),
            patch("performance_chain.time.monotonic", side_effect=[0, 3]),
        ):
            with self.assertRaises(AssertionError) as caught:
                chain.confirm_compress_submission(event)
        self.assertIs(caught.exception, failure)
        rows = [
            json.loads(line)
            for line in (self.root / "input-boundaries.jsonl")
            .read_text()
            .splitlines()
        ]
        self.assertEqual(rows[-1]["phase"], "confirmation_failed")
        self.assertIn("journal failure", rows[-1]["capture_error"])
        chain.wait.assert_called_once()
        self.assertEqual(chain.wait.call_args.kwargs["timeout"], 5)

    def test_random_splits_and_bounded_reads(self):
        rng = random.Random(20261203)
        terminal = self.terminal
        for _ in range(100):
            tool = dict(id=uuid4().hex, run=uuid4().hex, state="running")
            text = "".join(rng.choices('汉😀\n\r\t\\"abc', k=300))
            record = dict(tools=[tool, tool], text=text)
            data = (json.dumps(record, ensure_ascii=False) + "\n").encode()
            previous = terminal.snapshot()
            with terminal.journal.open("ab") as stream:
                for byte in data[:-1]:
                    stream.write(bytes([byte]))
                    stream.flush()
                    self.assertEqual(terminal.snapshot(), previous)
                stream.write(data[-1:])
            with patch("performance_chain.time.monotonic_ns", return_value=17):
                self.assertEqual(terminal.snapshot(), record)
            before = list(terminal.tool_state_observations)
            observer = terminal.journal_observer
            count = observer.bytes_read
            self.assertEqual(terminal.snapshot(), record)
            self.assertEqual(observer.bytes_read - count, 256)
            self.assertEqual(terminal.tool_state_observations, before)

    def test_recovery_and_explicit_errors(self):
        terminal = self.terminal
        for data in (b"{}\n" * 100, b'{"tools": []}\n'):
            terminal.journal.write_bytes(data)
            expected = json.loads(data.splitlines()[-1])
            self.assertEqual(terminal.snapshot(), expected)
        replacement = self.root / "replacement"
        replacement.write_bytes(b"{}\n")
        replacement.replace(terminal.journal)
        self.assertEqual(terminal.snapshot(), {})
        terminal.journal.unlink()
        self.assertEqual(terminal.snapshot(), {})
        for data in (b"{invalid}\n", b'"\xff"\n'):
            with self.subTest(data=data), self.assertRaises(ValueError):
                terminal.journal.write_bytes(data)
                terminal.snapshot()
            terminal.journal_observer.reset()

    def test_generated_states_keep_first_observation(self):
        terminal = self.terminal
        for _ in range(100):
            identity = uuid4().hex
            run = uuid4().hex
            expected = []
            for index, state in enumerate(("queued", "running", "completed")):
                record = {
                    "tools": [
                        {
                            "id": identity,
                            "run": run,
                            "state": state,
                        }
                    ]
                }
                with terminal.journal.open("ab") as stream:
                    stream.write((json.dumps(record) + "\n").encode())
                observed_at = index + 100
                with patch(
                    "performance_chain.time.monotonic_ns",
                    return_value=observed_at,
                ):
                    terminal.snapshot()
                expected.append((state, observed_at))
                with patch(
                    "performance_chain.time.monotonic_ns", return_value=99999
                ):
                    terminal.snapshot()
            actual = [
                (row["state"], row["first_observed_ns"])
                for row in terminal.tool_state_observations
                if row["call_id"] == identity
            ]
            self.assertEqual(actual, expected)

    def test_provider_and_controller_share_serialized_observer(self):
        entered = threading.Event()
        release = threading.Event()
        attempted = threading.Event()
        second_entered = threading.Event()
        calls = []
        errors = []

        def observed():
            calls.append(threading.get_ident())
            if len(calls) == 1:
                entered.set()
            else:
                second_entered.set()
            if not release.wait(2):
                raise AssertionError("测试未释放首个Journal读取")
            return {}

        self.terminal.journal_observer = Mock(snapshot=observed)

        def read(second=False):
            if second:
                attempted.set()
            try:
                self.terminal.snapshot()
            except Exception as error:
                errors.append(error)

        first = threading.Thread(target=read)
        second = threading.Thread(target=read, args=(True,))
        first.start()
        try:
            self.assertTrue(entered.wait(1))
            second.start()
            self.assertTrue(attempted.wait(1))
            self.assertFalse(
                second_entered.wait(0.1),
                "Provider与PTY线程同时进入状态型观察器",
            )
        finally:
            release.set()
            first.join(2)
            if second.ident is not None:
                second.join(2)
        self.assertFalse(first.is_alive())
        self.assertFalse(second.is_alive())
        self.assertEqual(len(calls), 2)
        self.assertEqual(errors, [])

    def test_ui_requires_current_frame_marker_and_completed_header(self):
        terminal = self.terminal
        terminal.master = 91
        terminal.stream = SimpleNamespace(feed=lambda _: None)
        for _ in range(100):
            identity, marker = uuid4().hex, uuid4().hex
            terminal.audit_provider = SimpleNamespace(
                calls=[
                    {
                        "call_id": identity,
                        "source_marker": marker,
                    }
                ]
            )
            frames = (
                marker,
                identity + " completed",
                identity + " running\n" + marker,
                uuid4().hex + " completed\n" + marker,
                identity + " completed\n" + marker,
            )
            for index, frame in enumerate(frames):
                with patch(
                    "performance_chain.select.select",
                    return_value=([91], [], []),
                ), patch(
                    "performance_chain.os.read", return_value=b"x"
                ), patch.object(
                    terminal, "visible", return_value=frame
                ), patch(
                    "performance_chain.time.monotonic_ns", return_value=137
                ):
                    terminal.pump()
                self.assertEqual(
                    identity in terminal.ui_tool_observations,
                    index == len(frames) - 1,
                )
            self.assertEqual(
                terminal.ui_tool_observations[identity]["first_observed_ns"],
                137,
            )

    def test_malformed_journal_finalization_keeps_failure_and_cleanup(self):
        terminal = self.terminal
        for data in (b"{invalid}\n", b'"\xff"\n'):
            with self.subTest(data=data):
                terminal.journal.write_bytes(data)
                if hasattr(terminal, "journal_observer"):
                    terminal.journal_observer.reset()
                terminal.process = SimpleNamespace(
                    args=["synthetic-host"],
                    poll=lambda: 1,
                    returncode=1,
                )
                terminal.visible = lambda: "failure-evidence"
                terminal.until = lambda *a, **k: terminal.snapshot()
                terminal.dispose = Mock()
                provider = SimpleNamespace(
                    errors=[],
                    records=[],
                    protocol="responses",
                    endpoint="http://127.0.0.1:1",
                )
                args = SimpleNamespace(
                    output=self.root / uuid4().hex,
                    protocol="responses",
                    seed=20261203,
                    rounds=30,
                    binary=Path("synthetic-host"),
                    binary_sha256=uuid4().hex,
                    smoke=True,
                    tool_kind="fs.read",
                    isolate_compression_samples=False,
                    provider_wait=0,
                    stream_wait=0,
                    timeout=2,
                )
                with patch("performance_chain.generate"), patch(
                    "performance_chain.create_terminal", return_value=terminal
                ), patch(
                    "performance_chain.local_provider",
                    return_value=nullcontext(provider),
                ), patch(
                    "performance_chain.cleanup_group",
                    return_value={"status": "pass"},
                ) as cleanup:
                    result = run_scenario(args, "normal")
                archived = args.output / "responses/normal/result.json"
                self.assertEqual(json.loads(archived.read_text()), result)
                self.assertEqual(result["status"], "fail")
                self.assertIn("journal_evidence_error", result)
                self.assertIn("error", result)
                cleanup.assert_called_once_with(terminal.process)
                terminal.dispose.assert_called_once()
