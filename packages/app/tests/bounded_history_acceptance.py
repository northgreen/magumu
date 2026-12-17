#!/usr/bin/env python3
"""Linux PTY probe for §4.2; emit JSONL observations from synthetic journals."""

import argparse
from contextlib import closing, contextmanager
from copy import deepcopy
import errno
import json
import math
import os
from pathlib import Path
import select
import shutil
import sqlite3
from statistics import median
import sys
from tempfile import TemporaryDirectory
import time
from http.server import BaseHTTPRequestHandler
from itertools import groupby
from typing import cast
from uuid import uuid4

from journal_snapshot import read_snapshot
from performance_ui_capture import Capture, verify_frozen_binary
from performance_ui_fixture import Fixture


SIZES_MIB = (16, 64, 128)
MIB = 1024**2
COLD_MESSAGES = 2048
COLD_PROJECT = "bounded-history-cold"
PROMPT = "PERF_idle_bounded_history"
TAIL = "DONE_" + PROMPT
MODEL = "local/test"


class HistoryFixture(Fixture):
    def __init__(self, destination):
        super().__init__(destination)
        self.journal = None
        self.summary_required = False
        fixture = self
        handler_class = cast(
            type[BaseHTTPRequestHandler], self.server.RequestHandlerClass
        )

        class Handler(handler_class):
            def send_error(self, code, message=None, explain=None):
                fixture.event(phase="rejected", status=code)
                super().send_error(code, message, explain)

        self.server.RequestHandlerClass = Handler

    def config(self):
        config = super().config()
        config["summary"] = {"model": "local/summary"}
        config["providers"][0]["models"].append(
            dict(name="summary", model="summary", context_length=262144)
        )
        return config

    def respond(self, handler, body):
        if body.get("model") != "summary":
            if self.summary_required:
                self.check_persisted_summary()
            return super().respond(handler, body)
        self.event(phase="summary_request")
        handler.send_response(200)
        handler.send_header("Content-Type", "text/event-stream")
        handler.end_headers()
        self.emit(handler, {"content": "Archived synthetic assistant history."})
        handler.wfile.write(b"data: [DONE]\n\n")
        handler.wfile.flush()
        self.event(phase="summary_done")

    def check_persisted_summary(self):
        database = self.journal.with_suffix(".sqlite")
        with closing(sqlite3.connect(database.as_uri() + "?mode=ro", uri=True)) as db:
            summaries = db.execute(
                "SELECT owner, k, body FROM entity_chunks "
                "WHERE namespace='session.summaries' ORDER BY owner, k, ordinal"
            )
            for _, chunks in groupby(summaries, key=lambda row: row[:2]):
                summary = json.loads(b"".join(row[2] for row in chunks))
                # Automatic compression retains the latest four messages.
                oldest_retained = COLD_MESSAGES + 3 - 4
                if (
                    summary["active"]
                    and summary["start"] == 0
                    and summary["end"] == oldest_retained
                ):
                    self.event(phase="summary_durable", coverage=summary["end"])
                    return
        self.event(phase="summary_missing_at_foreground")

    def request_phases_since(self, offset):
        with self.lock:
            return [
                (event["phase"], event.get("status"), event.get("token"))
                for event in self.events[offset:]
            ]

    def requests_since(self, offset, process):
        with self.lock:
            events = self.events[offset:]
        rejected = [event["status"] for event in events if event["phase"] == "rejected"]
        if rejected:
            raise RuntimeError(
                f"{process}: loopback rejected requests with HTTP {rejected}"
            )
        return [event["token"] for event in events if event["phase"] == "request"]

    @contextmanager
    def expect_requests(self, process, *expected):
        with self.lock:
            offset = len(self.events)
        yield offset
        accepted = self.requests_since(offset, process)
        if accepted != list(expected):
            raise RuntimeError(
                f"{process}: expected {len(expected)} accepted requests {expected!r}, "
                f"got {len(accepted)} {accepted!r}"
            )


class HistoryCapture(Capture):
    """Stage input before Capture's launch clock without a child wrapper."""

    def __init__(self, binary, root, config, seed=None, *, debug=False):
        self.seed = seed
        super().__init__(
            binary, root, config, debug=debug, perf=debug, observe_metrics=False
        )

    def set_size(self, columns, rows):
        super().set_size(columns, rows)
        # Capture first sizes the PTY after assigning journal, before Popen.
        if self.seed is not None:
            shutil.copyfile(self.seed, self.journal.with_suffix(self.seed.suffix))
            self.seed = None

    def finish(self):
        master = os.dup(self.master)
        try:
            result = super().finish()
            if result["exitcode"] != 0:
                # Drain the child's last write after Capture closes its files.
                with (self.root / "terminal.raw").open("ab") as transcript:
                    while select.select([master], [], [], 0)[0]:
                        try:
                            tail = os.read(master, 4096)
                        except OSError as error:
                            if error.errno != errno.EIO:
                                raise
                            break
                        if not tail:
                            break
                        transcript.write(tail)
            return result
        finally:
            os.close(master)

    def editor_ready(self):
        screen = self.visible()
        footer = screen.splitlines()[-1]
        return (
            "项目：仅本次信任" in screen
            and footer.lstrip().startswith("[edit] Builder ")
            and MODEL in footer
        )

    def draft_is(self, expected):
        return (
            self.editor_ready() and self.visible().splitlines()[-6].strip() == expected
        )

    def echo(self, key):
        self.until(lambda: self.draft_is(""), "empty synthetic draft")
        measured = self.measure(key.encode(), lambda: self.draft_is(key), "echo")
        self.send("\x7f")
        self.until(lambda: self.draft_is(""), "backspace cleared synthetic draft")
        return measured


def encode(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


def fingerprint(parts):
    digest = 0xCBF29CE484222325
    for part in parts:
        for byte in part.encode("utf-8"):
            digest = ((digest ^ byte) * 0x100000001B3) & ((1 << 64) - 1)
    return digest


def source_digest(message_json):
    return fingerprint(("[", message_json, "]"))


def summary_digest(message_json):
    def parts():
        yield "["
        yield message_json
        for _ in range(COLD_MESSAGES - 1):
            yield ","
            yield message_json
        yield "]"

    return fingerprint(parts())


def cold_session(active, owner):
    session = deepcopy(active)
    recovery = session["recovery"]
    for name, value in recovery.items():
        if isinstance(value, list):
            value.clear()
    recovery.update(
        project={"id": COLD_PROJECT},
        materialized=None,
        materialization_epoch=0,
        revision=0,
        next_operation=0,
        historian_generation=0,
        next_message=COLD_MESSAGES,
        tool_selection={"tools": []},
    )
    recovery["stats"] = {key: type(value)() for key, value in recovery["stats"].items()}
    session.update(id=owner, context_tokens=0, context_revision=0, summaries=[])
    del session["messages"]
    return session


def write_legacy_seed(path, snapshot, owner, size_mib, args):
    """Stream synthetic bodies into the production SQLite importer."""
    referenced = args.referenced
    summarized = args.summarized
    active = next(iter(snapshot["sessions"].values()))
    session = deepcopy(active) if referenced else cold_session(active, owner)
    recovery = session["recovery"]
    tail = session.pop("messages", [])
    tail_sources = recovery["sources"]
    if referenced:
        if (
            any(
                recovery[field]
                for field in (
                    "deleted_sources",
                    "operations",
                    "restored",
                    "compartments",
                )
            )
            or session["summaries"]
        ):
            raise ValueError("referenced seed must have an uncomplicated active tail")
        recovery["materialized"] = None
        recovery["next_message"] += COLD_MESSAGES
        session["context_tokens"] = 0
        tail_sources = [
            dict(
                reference={
                    **entry["reference"],
                    "message": entry["reference"]["message"] + COLD_MESSAGES,
                },
                ordinal=entry["ordinal"] + COLD_MESSAGES,
            )
            for entry in tail_sources
        ]
    project = recovery["project"]
    reference = dict(project=project, session=owner, part="Message", call=None)
    content = "cold " * (size_mib * MIB // COLD_MESSAGES // 5)
    content = content.ljust(size_mib * MIB // COLD_MESSAGES, "x")
    role = "assistant" if summarized or args.compressible else "user"
    message = encode(dict(role=role, content=content, calls=[], call_id=None))
    if summarized:
        session["summaries"] = [
            dict(
                start=0,
                end=COLD_MESSAGES,
                source_digest=summary_digest(message),
                text="Archived assistant notes for the history acceptance probe.",
                generator=MODEL,
                active=True,
            )
        ]
    reference["digest"] = source_digest(message)
    recovery["sources"] = [
        dict(reference={**reference, "message": i + 1}, ordinal=i)
        for i in range(COLD_MESSAGES)
    ] + tail_sources
    root = {**snapshot, "next_id": snapshot["next_id"] if referenced else owner}
    del root["sessions"]
    with path.open("x", encoding="utf-8") as output:
        output.write(encode(root)[:-1] + ',"sessions":{')
        if not referenced:
            output.write(encode(str(active["id"])) + ":" + encode(active) + ",")
        output.write(encode(str(owner)) + ":" + encode(session)[:-1] + ',"messages":[')
        for index in range(COLD_MESSAGES):
            output.write(("," if index else "") + message)
        for entry in tail:
            output.write("," + encode(entry))
        output.write("]}}}\n")
    return project["id"], recovery["sources"]


def prepare_active(binary, fixture, root):
    with captured_terminal(binary, root, fixture.config()) as terminal:
        terminal.until(terminal.editor_ready, "configured Builder editor", 30)
        terminal.echo("x")
        terminal.submit(PROMPT)
        terminal.until(lambda: TAIL in terminal.visible(), "local model tail", 30)
    snapshot = read_snapshot(terminal.journal)
    if len(snapshot["agents"]) != 1 or len(snapshot["sessions"]) != 1:
        raise ValueError("expected one active agent and one active session")
    if not any(
        m["content"] == TAIL
        for s in snapshot["sessions"].values()
        for m in s["messages"]
    ):
        raise ValueError("active conversation tail was not persisted")
    return snapshot


@contextmanager
def captured_terminal(*args, **kwargs):
    terminal = HistoryCapture(*args, **kwargs)
    try:
        yield terminal
    except BaseException as error:
        try:
            require_clean_exit(terminal.finish(), terminal.root)
        except Exception as cleanup:
            error.add_note(f"PTY cleanup: {cleanup}")
        raise
    else:
        require_clean_exit(terminal.finish(), terminal.root)


def require_clean_exit(result, root):
    groups = result["group_cleanup"]["session_groups"].values()
    if (
        result["exitcode"] != 0
        or not result["termios_restored"]
        or any(group["signals"] or group["remaining"] for group in groups)
        or result["group_cleanup"]["signals"]
    ):
        transcript = root / "terminal.raw"
        if transcript.is_file():
            with transcript.open("rb") as stream:
                stream.seek(max(0, transcript.stat().st_size - 4096))
                tail = stream.read().decode("utf-8", errors="replace")
            print(f"PTY transcript tail: {tail!r}", file=sys.stderr)
        raise RuntimeError(f"unclean PTY shutdown: {result}")


def wait_for_tail(terminal):
    return terminal.until(
        lambda: terminal.editor_ready() and TAIL in terminal.visible(),
        "restored active tail and configured editor",
        120,
    )


def source_fingerprints(database):
    with closing(
        sqlite3.connect(database.as_uri() + "?mode=ro", uri=True)
    ) as connection:
        rows = connection.execute(
            "SELECT m.project, m.session, m.message, m.ordinal, m.version, "
            "m.source, c.fingerprint, t.version "
            "FROM messages m JOIN commits c ON c.seq=m.created "
            "LEFT JOIN tombstones t USING (project, session, message)"
        )
        return {row[:3]: row[3:] for row in rows}


def verify_source_fingerprints(database, expected):
    actual = source_fingerprints(database)
    for identity, fingerprint in expected.items():
        if actual.get(identity) != fingerprint:
            project, session, message = identity
            raise ValueError(
                f"persisted source fingerprint changed for {project}/"
                f"{int.from_bytes(session, 'big')}/{int.from_bytes(message, 'big')}"
            )
    return len(expected)


def generate_after_restore(terminal, fixture, offset, label, prompt):
    fixture.journal = terminal.journal
    wait_for_tail(terminal)
    reply = "DONE_" + prompt
    if reply in terminal.visible() or fixture.requests_since(offset, label):
        raise RuntimeError(
            f"{label}: generation started before fresh prompt submission"
        )
    start = time.monotonic_ns()
    terminal.submit(prompt)

    def finished():
        accepted = fixture.requests_since(offset, label)
        if accepted and accepted != [prompt]:
            raise RuntimeError(f"{label}: unexpected accepted requests {accepted!r}")
        screen = terminal.visible()
        if "执行未完成" in screen and "FAILED" in screen:
            phases = fixture.request_phases_since(offset)
            raise RuntimeError(f"{label}: restored turn failed, phases={phases!r}")
        return (
            accepted == [prompt]
            and fixture.has(prompt, "done")
            and reply in screen
            and terminal.editor_ready()
        )

    try:
        end = terminal.until(finished, f"{label}: fresh loopback reply {reply}", 120)
    except TimeoutError as error:
        phases = fixture.request_phases_since(offset)
        raise TimeoutError(f"{error}, loopback phases={phases!r}") from error
    return dict(prompt=prompt, reply=reply, reply_visible_ms=(end - start) / 1e6)


def generation_sample(binary, fixture, root, config, database, size_mib, args):
    label = f"{size_mib} MiB generate-after-restore"
    prompt = f"PERF_idle_restore_{size_mib}_{uuid4().hex}"
    expected = source_fingerprints(database)
    print(f"Waiting for {label} loopback reply…", file=sys.stderr, flush=True)
    fixture.summary_required = args.compressible
    with fixture.expect_requests(label, prompt) as offset:
        datum = run_sample(
            binary,
            root,
            config,
            database,
            lambda terminal: generate_after_restore(
                terminal, fixture, offset, label, prompt
            ),
            after_exit=lambda journal: verify_source_fingerprints(journal, expected),
            debug=True,
        )
    fixture.summary_required = False
    phases = fixture.request_phases_since(offset)
    summary_requests = sum(phase == "summary_request" for phase, _, _ in phases)
    summary_done = sum(phase == "summary_done" for phase, _, _ in phases)
    if args.compressible and (not summary_requests or summary_done != summary_requests):
        raise RuntimeError(f"{label}: incomplete summary stream: {phases!r}")
    if args.compressible and ("summary_durable", None, None) not in phases:
        raise RuntimeError(f"{label}: foreground request preceded durable summary")
    if args.summarized and summary_requests:
        raise RuntimeError(f"{label}: covered history was summarized again")
    emit(
        event="generation",
        size_mib=size_mib,
        summary_requests=summary_requests,
        accepted_requests=1,
        clean_process_exit=True,
        **datum,
    )


def verify_tail_links(connection, owner, tail):
    rows = connection.execute(
        "SELECT k, run FROM entity_message_runs WHERE owner=? AND k>=? ORDER BY k",
        (str(owner), f"{COLD_MESSAGES:020}"),
    )
    links = [(int(k), int.from_bytes(run, "big")) for k, run in rows]
    expected = [
        (ordinal, message["run"]) for ordinal, message in enumerate(tail, COLD_MESSAGES)
    ]
    if links != expected:
        raise ValueError(f"archived active tail Run links changed: {links!r}")
    for run in {run for _, run in links}:
        row = connection.execute(
            "SELECT body FROM entity_chunks "
            "WHERE namespace='run_sessions' AND owner='' AND k=? AND ordinal=0",
            (str(run),),
        ).fetchone()
        if row is None or json.loads(row[0]) != owner:
            raise ValueError(f"Run {run} no longer links to live session {owner}")


def archive_evidence(database, project, owner, expected_bytes, sources, tail):
    uri = database.as_uri() + "?mode=ro"
    with closing(sqlite3.connect(uri, uri=True)) as connection:
        scope = (project, owner.to_bytes(8, "big"))
        archive_rows = connection.execute(
            "SELECT message, ordinal, source FROM messages "
            "WHERE project=? AND session=? ORDER BY ordinal",
            scope,
        )
        entries = []
        for message, ordinal, source in archive_rows:
            reference = json.loads(source)
            presentation = reference.pop("presentation", None)
            ordinal = int.from_bytes(ordinal, "big")
            if tail and ordinal >= COLD_MESSAGES:
                tail_message = tail[ordinal - COLD_MESSAGES]
                if presentation is None or presentation["run"] != tail_message["run"]:
                    raise ValueError("archive presentation lost the active tail Run")
            if reference["message"] != int.from_bytes(message, "big"):
                raise ValueError("archive source identity differs from its message key")
            entries.append(dict(reference=reference, ordinal=ordinal))
        if entries != sources:
            raise ValueError("archive source identities or absolute ordinals changed")
        prefix_scope = (*scope, COLD_MESSAGES.to_bytes(8, "big"))
        (count,) = connection.execute(
            "SELECT count(*) FROM messages WHERE project=? AND session=? AND ordinal<?",
            prefix_scope,
        ).fetchone()
        (body_bytes,) = connection.execute(
            "SELECT sum(length(c.data)) FROM chunks c JOIN messages m "
            "USING (project, session, message) "
            "WHERE m.project=? AND m.session=? AND m.ordinal<? AND c.field=1",
            prefix_scope,
        ).fetchone()
        if tail:
            verify_tail_links(connection, owner, tail)
    if (count, body_bytes) != (COLD_MESSAGES, expected_bytes):
        raise ValueError(
            f"unexpected synthetic archive: {count} messages, {body_bytes} bytes"
        )
    if tail:
        return dict(
            project=project,
            session_id=owner,
            synthetic_messages=count,
            synthetic_body_bytes=body_bytes,
            tail_source_ids=[
                entry["reference"]["message"] for entry in sources[COLD_MESSAGES:]
            ],
            tail_ordinals=[entry["ordinal"] for entry in sources[COLD_MESSAGES:]],
            tail_run_ids=sorted({message["run"] for message in tail}),
            sqlite_bytes=database.stat().st_size,
        )
    return dict(
        cold_messages=count,
        cold_body_bytes=body_bytes,
        sqlite_bytes=database.stat().st_size,
    )


def prepare_database(binary, config, root, scenario, snapshot, size_mib, args):
    referenced = args.referenced
    active = next(iter(snapshot["sessions"].values()))
    owner = active["id"] if referenced else snapshot["next_id"] + 1
    source = scenario / "history.jsonl"
    project, sources = write_legacy_seed(source, snapshot, owner, size_mib, args)
    try:
        with captured_terminal(binary, root, config, seed=source) as terminal:
            try:
                wait_for_tail(terminal)
            except Exception:
                print(terminal.visible(), file=sys.stderr)
                if terminal.log.exists():
                    lines = terminal.log.read_text().splitlines()
                    print("\n".join(lines[-12:]), file=sys.stderr)
                raise
    finally:
        source.unlink()
    database = terminal.journal.with_suffix(".sqlite").rename(scenario / "seed.sqlite")
    shutil.rmtree(root)
    return database, archive_evidence(
        database,
        project,
        owner,
        size_mib * MIB,
        sources,
        active["messages"] if referenced else [],
    )


def proc_values(pid, file, names):
    values = {}
    for line in Path(f"/proc/{pid}/{file}").read_text().splitlines():
        key, _, value = line.partition(":")
        if key in names:
            amount, *unit = value.split()
            values[key] = int(amount) * (1024 if unit == ["kB"] else 1)
    if values.keys() != set(names):
        raise ValueError(f"/proc/{pid}/{file} missing {set(names) - values.keys()}")
    return values


def startup_observation(terminal):
    ready = wait_for_tail(terminal)
    echo = terminal.echo("x")
    deadline = time.monotonic() + 1
    while time.monotonic() < deadline:
        terminal.pump()
    pid = terminal.process.pid
    return dict(
        tail_visible_ms=(ready - terminal.start_ns) / 1e6,
        interactive_ms=(echo["end_ns"] - terminal.start_ns) / 1e6,
        retained_after_ms=(time.monotonic_ns() - terminal.start_ns) / 1e6,
        retained_bytes=proc_values(
            pid,
            "smaps_rollup",
            (
                "Rss",
                "Pss",
                "Private_Clean",
                "Private_Dirty",
            ),
        ),
        process_io_bytes=proc_values(pid, "io", ("rchar", "read_bytes")),
    )


def emit(**data):
    print(encode(data), flush=True)


def run_sample(
    binary, root, config, database, operation, *, after_exit=None, debug=False
):
    try:
        with captured_terminal(
            binary, root, config, seed=database, debug=debug
        ) as terminal:
            try:
                datum = operation(terminal)
            except Exception:
                print(terminal.visible(), file=sys.stderr)
                if debug and terminal.log.exists():
                    events = (
                        "checkpoint_timing",
                        "checkpoint_gate",
                        "model_request_prepared",
                        "context_full_rebuild_input",
                    )
                    lines = (
                        line
                        for line in terminal.log.read_text().splitlines()
                        if any(event in line for event in events)
                    )
                    print("\n".join(list(lines)[-40:]), file=sys.stderr)
                raise
        if after_exit is not None:
            datum["preserved_sources"] = after_exit(
                terminal.journal.with_suffix(".sqlite")
            )
        return datum
    finally:
        shutil.rmtree(root)


def interaction(terminal, size_mib, count):
    wait_for_tail(terminal)
    samples = []
    for index in range(count):
        measured = terminal.echo("j" if index % 2 else "k")
        emit(event="echo", size_mib=size_mib, index=index, **measured)
        samples.append(measured["latency_ms"])
    return sorted(samples)[math.ceil(0.95 * count) - 1]


def measure_size(args, fixture, root, scenario, snapshot, size_mib):
    mode = "referenced" if args.referenced else "cold"
    print(f"Preparing {size_mib} MiB {mode} archive…", file=sys.stderr, flush=True)
    config = fixture.config()
    with fixture.expect_requests(f"{size_mib} MiB seed import"):
        database, archive = prepare_database(
            args.binary, config, root, scenario, snapshot, size_mib, args
        )
    emit(event="archive", size_mib=size_mib, **archive)
    warmups, runs, echoes = (0, 1, 5) if args.quick else (2, 8, 30)
    measured = []
    for index in range(warmups + runs):
        with fixture.expect_requests(f"{size_mib} MiB startup {index}"):
            datum = run_sample(args.binary, root, config, database, startup_observation)
        emit(
            event="startup",
            size_mib=size_mib,
            index=index,
            warmup=index < warmups,
            **datum,
        )
        if index >= warmups:
            measured.append(datum["retained_bytes"]["Rss"])
    with fixture.expect_requests(f"{size_mib} MiB idle echo"):
        p95 = run_sample(
            args.binary,
            root,
            config,
            database,
            lambda terminal: interaction(terminal, size_mib, echoes),
        )
    emit(
        event="summary",
        size_mib=size_mib,
        rss_median_bytes=median(measured),
        rss_min_bytes=min(measured),
        rss_max_bytes=max(measured),
        echo_count=echoes,
        echo_p95_ms=p95,
        echo_target_ms=50,
        echo_target_status="failed"
        if p95 > 50
        else "insufficient_samples"
        if args.quick
        else "met_for_idle_echo",
        clean_process_exits=True,
        bounded_runtime="unverified",
    )
    if args.generate_after_restore:
        generation_sample(args.binary, fixture, root, config, database, size_mib, args)
    return p95 <= 50


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--binary",
        type=lambda path: Path(path).resolve(),
        required=True,
        help="magumu in a complete frozen installation",
    )
    parser.add_argument("--sha256", required=True, help="expected frozen host digest")
    parser.add_argument(
        "--sizes", nargs="+", type=int, choices=SIZES_MIB, default=SIZES_MIB
    )
    parser.add_argument("--quick", action="store_true", help="one launch, five echoes")
    parser.add_argument(
        "--referenced",
        action="store_true",
        help="prepend history to the live Agent Session",
    )
    parser.add_argument(
        "--generate-after-restore",
        action="store_true",
        help="check a fresh loopback reply in a separate launch at each selected size",
    )
    parser.add_argument(
        "--summarized",
        action="store_true",
        help="cover the live session's synthetic assistant history with a summary",
    )
    parser.add_argument(
        "--compressible",
        action="store_true",
        help="seed uncovered assistant history for automatic compression",
    )
    args = parser.parse_args()
    if args.compressible and (not args.referenced or args.summarized):
        parser.error("--compressible requires --referenced without --summarized")
    if args.summarized and not args.referenced:
        parser.error("--summarized requires --referenced")
    if not sys.platform.startswith("linux"):
        parser.error("Linux /proc is required")
    if not (args.binary.parent / "release-manifest.json").is_file():
        parser.error("expected a complete installation beside release-manifest.json")
    binary = verify_frozen_binary(args.binary)
    if binary["sha256"] != args.sha256.lower():
        parser.error("frozen host SHA-256 mismatch")
    emit(
        event="manifest",
        binary=binary,
        sizes_mib=args.sizes,
        quick=args.quick,
        **({"history_mode": "referenced"} if args.referenced else {}),
        **({"summarized": True} if args.summarized else {}),
        **({"generate_after_restore": True} if args.generate_after_restore else {}),
        viewport=[120, 35],
        cpu_affinity=sorted(os.sched_getaffinity(0)),
        model_context_tokens=262144,
        retained_idle_seconds=1,
        io_scope="whole process; not journal read ranges or body bytes",
        memory_scope="process residency; not live allocator bytes",
    )
    try:
        with TemporaryDirectory(prefix="magumu-bounded-history-") as directory:
            root = Path(directory)
            fixture = HistoryFixture(root / "loopback.jsonl")
            try:
                with fixture.expect_requests("active seed", PROMPT):
                    snapshot = prepare_active(args.binary, fixture, root / "run")
                shutil.rmtree(root / "run")
                outcomes = []
                for size in args.sizes:
                    with TemporaryDirectory(dir=root) as scenario:
                        outcomes.append(
                            measure_size(
                                args,
                                fixture,
                                root / "run",
                                Path(scenario),
                                snapshot,
                                size,
                            )
                        )
                if verify_frozen_binary(args.binary)["sha256"] != binary["sha256"]:
                    raise RuntimeError("frozen host changed during measurement")
                return 0 if all(outcomes) else 1
            finally:
                fixture.close()
    except Exception as error:
        emit(event="probe_error", error_type=type(error).__name__, error=str(error))
        return 1


if __name__ == "__main__":
    sys.exit(main())
