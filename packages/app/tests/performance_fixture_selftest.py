"""Synthetic 2026 fixture verification; never starts the application."""

import importlib.util
import argparse
import hashlib
import json
import os
from pathlib import Path
import random
import sys
import tempfile
import time
from types import SimpleNamespace
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[3]
OUTPUT = None
sys.dont_write_bytecode = True
sys.path.insert(0, str(ROOT / "packages/app/tests"))

from performance_ui_capture import Capture, JournalObserver

spec = importlib.util.spec_from_file_location(
    "driver", ROOT / "run_noncargo.py")
driver = importlib.util.module_from_spec(spec)
spec.loader.exec_module(driver)


def encoded(record):
    return (json.dumps(record, ensure_ascii=False) + "\n").encode()


def expect_error(operation, label):
    try:
        operation()
    except ValueError:
        return
    raise AssertionError(label)


class CountingReader:
    def __init__(self, stream):
        self.stream = stream
        self.bytes_read = 0

    def __getattr__(self, name):
        return getattr(self.stream, name)

    def read(self, size):
        data = self.stream.read(size)
        self.bytes_read += len(data)
        return data


def incremental_reads(root):
    path = root / "bounded.jsonl"
    path.write_bytes(encoded({"runs": {}, "text": "汉😀" * 10000}))
    observer = JournalObserver(path)
    observer.snapshot()
    appended = encoded({"runs": {}})
    with path.open("ab") as stream:
        stream.write(appended)
    with path.open("rb") as stream:
        reader = CountingReader(stream)
        observer.read_appended(reader)
        assert reader.bytes_read == 256 + len(appended)
    with path.open("rb") as stream:
        reader = CountingReader(stream)
        observer.read_appended(reader)
        assert reader.bytes_read == 256
    assert observer.latest == {"runs": {}}
    # Metadata-only changes must keep the hot path bounded as well.
    os.utime(path, None)
    with path.open("rb") as stream:
        reader = CountingReader(stream)
        observer.read_appended(reader)
        assert reader.bytes_read == 256
    assert observer.records_parsed == 2


def rewritten_head_growth(rng, root):
    """Review regression: preserve the old trailing 128 bytes, edit the head."""
    path = root / "head-growth.jsonl"
    old = {"head": "AAAA", "runs": {"1": {}},
           "padding": "".join(rng.choices("abcdef", k=1024))}
    data = encoded(old)
    path.write_bytes(data)
    observer = JournalObserver(path)
    assert observer.snapshot() == old
    changed = data.replace(b"AAAA", b"BBBB", 1)
    assert changed[-128:] == data[-128:]
    inode = path.stat().st_ino
    pending = b'{"runs":'
    with path.open("r+b") as stream:
        stream.write(changed)
        stream.write(pending)
    assert path.stat().st_ino == inode
    assert observer.snapshot() == dict(old, head="BBBB")
    assert observer.pending == pending
    assert observer.record_count == 1
    # A full subsequent snapshot deletes old ID-keyed records entirely.
    with path.open("ab") as stream:
        stream.write(b"{}}\n")
    assert observer.snapshot() == {"runs": {}}


def calibration_schema(root):
    from performance_ui_fixture import calibrate_snapshot_observer
    path, output = root / "calibrate.jsonl", root / "calibration.json"
    data = encoded({"runs": {"1": {}}}) + encoded({"text": "😀" * 100})
    path.write_bytes(data)
    calibrate_snapshot_observer(path, output, samples=2, measure_timing=False)
    report = json.loads(output.read_text())
    assert report["format_version"] == 2
    assert report["timing_measured"] is False
    cold = [s for s in report["samples"] if s["mode"].startswith("cold")]
    warm = [s for s in report["samples"] if s["mode"].startswith("warm")]
    assert len(cold) == len(warm) == 4
    assert all(s["bytes_read"] == len(data) for s in cold)
    assert all(s["records_parsed"] == 2 for s in cold)
    assert all(s["bytes_read"] == 256 for s in warm)
    assert all(s["records_parsed"] == 0 for s in warm)
    assert all("observer_wall_ns" not in s for s in report["samples"])
    original = output.read_bytes()
    try:
        calibrate_snapshot_observer(path, output, measure_timing=False)
    except FileExistsError:
        pass
    else:
        raise AssertionError("old report overwritten")
    assert output.read_bytes() == original


def journal_case(rng, root):
    path = root / "journal.jsonl"
    path.unlink(missing_ok=True)
    terminal = Capture.__new__(Capture)
    terminal.journal = path
    assert terminal.snapshot() == {}
    records = []
    for index in range(rng.randint(4, 15)):
        records.append({
            "runs": {str(i): {"state": rng.choice(["Running", "Cancelled"]),
                             "text": "".join(rng.choices("汉字😀éΩ", k=12))}
                     for i in range(index + 1)},
            "agents": {str(index): {"current": index}},
        })
    data = b"".join(map(encoded, records))
    consumed = b""
    expected = {}
    reads = 0
    while len(consumed) < len(data):
        size = rng.randint(1, 101)
        chunk = data[len(consumed):len(consumed) + size]
        with path.open("ab") as stream:
            stream.write(chunk)
        consumed += chunk
        complete = consumed.split(b"\n")[:-1]
        if complete:
            expected = json.loads(complete[-1])
        assert terminal.snapshot() == expected
        observer = terminal.journal_observer
        assert observer.offset == len(consumed)
        assert observer.pending == consumed.split(b"\n")[-1]
        assert terminal.snapshot() == expected
        reads += 1
    assert terminal.snapshot() == records[-1]
    assert terminal.journal_observer.record_count == len(records)
    replacement = {"runs": {}, "nonce": rng.getrandbits(64)}
    # Same inode truncation, then append; old indexed entries must disappear.
    path.write_bytes(b"")
    assert terminal.snapshot() == {}
    path.write_bytes(encoded(replacement))
    assert terminal.snapshot() == replacement
    # Truncate/regrow between polls, including a split UTF-8 scalar.
    large = {"text": "😀" * len(data), "runs": {}}
    path.write_bytes(encoded(large))
    assert terminal.snapshot() == large
    other = root / "replacement"
    other.write_bytes(encoded(replacement))
    other.replace(path)
    assert terminal.snapshot() == replacement
    path.unlink()
    assert terminal.snapshot() == {}
    return reads, len(records)


def contracts(root):
    host = root / "magumu"
    host.write_bytes(os.urandom(24))
    args = SimpleNamespace(binary=host, release=None, fixture=None,
                           tui_test=None, graphical=False,
                           trust_synthetic=False)
    env = driver.isolated_environment(root, args)
    assert env["USER"] == "magumu-fixture"
    assert env["MAGUMU_BIN"] == str(host)
    assert "DISPLAY" not in env and "WAYLAND_DISPLAY" not in env
    assert "SSH_AUTH_SOCK" not in env
    row = {"name": "pty_document_formats", "command": ["python", "entry"]}
    assert driver.command_for(row, args, root)[-2:] == ["--binary", str(host)]
    row["name"] = "pty_editor_conflict"
    expect_error(lambda: driver.command_for(row, args, root), "missing TUI")
    args.tui_test = host
    expect_error(lambda: driver.command_for(row, args, root), "host as TUI")
    test = root / "tui-test"
    test.write_bytes(os.urandom(24))
    test.chmod(0o700)
    args.tui_test = test
    assert driver.command_for(row, args, root)[-1] == str(test)
    test.write_bytes(host.read_bytes())
    expect_error(lambda: driver.command_for(row, args, root), "copied host")
    test.write_bytes(os.urandom(24))
    args.tui_test = None
    args.frozen_hash = driver.digest(host)
    blocked_row = dict(row, path="packages/app/tests/pty_editor_conflict.py",
                       timeout_s=1, status="pending-freeze",
                       safety={"source_sha256": {}}, category="frozen-binary")
    for name in ("isolated", "logs"):
        (OUTPUT / name).mkdir(exist_ok=True)
    with patch.object(driver.subprocess, "Popen") as spawn:
        result = driver.execute_one(blocked_row, args)
        spawn.assert_not_called()
    assert result["prerequisite_status"] == "blocked"
    assert result["business_status"] == "untested"
    assert result["attempted"] is False
    row["name"] = "document_formats_cli"
    (root / "magumu-diagram-worker").write_bytes(os.urandom(24))
    (root / "modules").mkdir()
    library = "libmagumu_document_formats_module.so"
    (root / "modules" / library).write_bytes(os.urandom(24))
    command = driver.command_for(row, args, root)
    assert command[-2] == "--artifacts"
    artifacts = Path(command[-1])
    assert {p.name for p in artifacts.iterdir()} == {
        "magumu", "magumu-diagram-worker", library}
    assert all(p.is_file() for p in artifacts.iterdir())
    return 15


def main():
    global OUTPUT
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--seed", type=int)
    parser.add_argument("--cases", type=int, default=100)
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    if args.cases < 1:
        parser.error("--cases must be positive")
    seed = args.seed if args.seed is not None else int.from_bytes(
        os.urandom(16), "big")
    OUTPUT = args.output or Path(
        "/tmp/magumu-remediation-results-20261202/fixtures"
    ) / f"selftest-{time.time_ns()}"
    OUTPUT.mkdir(parents=True, exist_ok=False)
    files = [ROOT / "run_noncargo.py", *(
        ROOT / "packages/app/tests" / name for name in (
            "performance_ui.py", "performance_ui_capture.py",
            "performance_ui_fixture.py", "performance_ui_scenarios.py",
            "pty_slash_arguments.py", "performance_fixture_selftest.py"))]
    hashes = {str(p.relative_to(ROOT)): hashlib.sha256(
        p.read_bytes()).hexdigest() for p in files}
    rng = random.Random(seed)
    chunks = records = 0
    with tempfile.TemporaryDirectory(prefix="fixture-properties-") as raw:
        root = Path(raw)
        for _ in range(args.cases):
            count, record_count = journal_case(rng, root)
            chunks += count
            records += record_count
        for data in (b"{bad}\n", b'{"x":"\xff"}\n', b"[]\n"):
            path = root / "bad.jsonl"
            path.write_bytes(data)
            observer = JournalObserver(path)
            expect_error(observer.snapshot, "malformed record")
            expect_error(observer.snapshot, "failure must remain visible")
        with patch.object(driver, "RESULTS", OUTPUT):
            contract_checks = contracts(root)
        incremental_reads(root)
        rewritten_head_growth(rng, root)
        calibration_schema(root)
    with patch.object(driver, "RESULTS", OUTPUT):
        driver.self_test()
    import performance_ui
    performance_ui.self_test()
    document = driver.inventory()
    with patch.object(driver, "RESULTS", OUTPUT):
        driver.save_inventory(document)
    for path in files:
        compile(path.read_bytes(), str(path), "exec")
    report = {
        "year": 2026, "seed": seed, "status": "passed",
        "property_cases": args.cases, "append_chunks": chunks,
        "complete_records": records, "malformed_checks": 6,
        "entry_contract_checks": contract_checks, "syntax_files": len(files),
        "legacy_fault_regressions": "passed",
        "incremental_read_bound_checks": 5,
        "head_rewrite_growth_regression": "passed",
        "snapshot_deletion_semantics": "passed",
        "calibration_counter_schema": "passed; timing disabled",
        "journal_writer_contract": {
            "path": "packages/run-controller/src/journal.rs",
            "sha256": hashlib.sha256(
                (ROOT / "packages/run-controller/src/journal.rs")
                .read_bytes()).hexdigest(),
            "append": "open:32-45; append:156-178",
            "recovery_truncation": "open:48-65; torn tail only",
            "atomic_replace": "checkpoint:180-198",
            "limit": "same-inode middle rewrites with preserved head/tail "
                     "anchors exceed the append-only writer contract",
        },
        "source_sha256": hashes,
        "app_executions": 0, "cargo_executions": 0,
        "performance_samples": 0, "business_coverage": "untested",
    }
    final_hashes = {str(p.relative_to(ROOT)): hashlib.sha256(
        p.read_bytes()).hexdigest() for p in files}
    assert hashes == final_hashes, "sources changed during test"
    (OUTPUT / "source-sha256.json").write_text(
        json.dumps(hashes, indent=2) + "\n")
    (OUTPUT / "verification.json").write_text(
        json.dumps(report, indent=2) + "\n")
    print(json.dumps(report, indent=2))
    print("Evidence:", OUTPUT)


if __name__ == "__main__":
    main()
