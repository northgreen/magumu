#!/usr/bin/env python3
"""隔离真实UI性能审计；须显式提供冻结binary，默认只自测统计。"""

import argparse
import ast
import csv
import hashlib
import json
import math
import os
from pathlib import Path
import sys
import time

from performance_ui_capture import Capture, PerfSample, process_metrics, verify_frozen_binary
from performance_ui_fixture import Fixture, launch_profile_fallback, calibrate_snapshot_observer
from performance_ui_scenarios import SCENARIOS, ready


DEFAULT_OUTPUT = Path("/tmp/magumu-remediation-results-20261202/fixtures/ui")
RESPONSE_GROUPS = (
    "idle_input", "model_wait_input", "model_wait_buffer",
    "model_wait_cancel", "stream_input", "tool_wait_input",
    "long_history_wheel", "long_history_resize", "parallel_busy_input",
    "parallel_agent_switch", "parallel_busy_idle_input",
    "parallel_busy_idle_buffer", "parallel_busy_idle_agent_switch",
)


def quantiles(values):
    """最近秩分位数；保留样本量及尾部分位数分辨率。"""
    ordered = sorted(values)
    if not ordered:
        return {
            "n": 0,
            "p50_ms": None,
            "p95_ms": None,
            "p99_ms": None,
            "coverage": "untested",
        }
    return {
        "n": len(ordered),
        **{
            f"p{p}_ms": ordered[math.ceil(len(ordered) * p / 100) - 1]
            for p in (50, 95, 99)
        },
        "coverage": "sufficient" if len(ordered) >= 30 else "n<30",
        "tail_resolution": "p99 is maximum when n<100"
        if len(ordered) < 100
        else "nearest-rank",
    }


def environment():
    frequencies = {}
    base = Path("/sys/devices/system/cpu")
    for path in sorted(base.glob("cpu[0-9]*/cpufreq/scaling_cur_freq")):
        try:
            frequencies[path.parts[-3]] = int(path.read_text())
        except (OSError, ValueError):
            continue
    return {
        "monotonic_ns": time.monotonic_ns(),
        "loadavg": os.getloadavg(),
        "frequency_khz": frequencies,
        "python": sys.version,
        "platform": os.uname(),
        "clock": str(time.get_clock_info("monotonic")),
    }


class Results:
    def __init__(self, root):
        self.root = root
        self.events = []

    def emit(self, event):
        self.events.append(event)
        with (self.root / "events.jsonl").open("a") as output:
            output.write(json.dumps(event, ensure_ascii=False) + "\n")

    def report(self):
        groups = sorted({e["scenario"] for e in self.events})
        rows = []
        for group in groups:
            events = [e for e in self.events if e["scenario"] == group]
            values = [
                e["latency_ms"]
                for e in events
                if e.get("status") == "pass" and "latency_ms" in e
            ]
            failures = [e for e in events if e.get("status") in (
                "fail", "timeout", "process_exit", "prerequisite_failed")]
            status = "fail" if failures else events[-1]["status"]
            if not failures and group in RESPONSE_GROUPS and len(values) < 30:
                status = "fail" if values else "untested"
            rows.append(
                {
                    "scenario": group,
                    "status": status,
                    "failed": len(failures),
                    **quantiles(values),
                }
            )
        (self.root / "summary.json").write_text(
            json.dumps(rows, ensure_ascii=False, indent=2)
        )
        with (self.root / "summary.csv").open("w") as output:
            fields = [
                "scenario",
                "status",
                "failed",
                "n",
                "p50_ms",
                "p95_ms",
                "p99_ms",
                "coverage",
                "tail_resolution",
            ]
            writer = csv.DictWriter(output, fieldnames=fields)
            writer.writeheader()
            writer.writerows(rows)
        return rows


def startup(binary, destination, fixture, results):
    for index in range(10):
        terminal = None
        event = {
            "scenario": "startup",
            "index": index,
            "warmup": index < 2,
            "cache": "warm filesystem cache; sequential process restarts",
        }
        try:
            terminal = Capture(binary, destination / f"startup-{index:02d}",
                               fixture.config(), debug=True)
            response = ready(terminal)
            event.update(
                status="pass",
                popen_ms=(terminal.popen_return_ns - terminal.start_ns) / 1e6,
                first_frame_ms=(terminal.first_frame_ns - terminal.start_ns) / 1e6,
                interactive_echo_ms=(response["end_ns"] - terminal.start_ns) / 1e6,
                first_input_response_ms=response["latency_ms"],
                metrics=process_metrics(terminal.process.pid),
            )
        except Exception as error:
            event.update(
                status="fail", error_type=type(error).__name__, error=str(error)
            )
        finally:
            if terminal is not None:
                event.update(terminal.finish())
        stages = event.get("stages_cumulative_ms", [])
        setup = next(
            (s["elapsed_ms"] for s in stages if s.get("stage") == "setup"), None
        )
        event["setup_ready_stage_cumulative_ms"] = setup
        event["ready_definition"] = "setup stage present AND unique input echoed"
        if setup is None:
            event.update(status="fail", error="setup stage evidence missing")
        if event.get("exitcode") != 0 or not event.get("termios_restored"):
            event["status"] = "fail"
        results.emit(event)
        if index >= 2 and event["status"] == "pass":
            for key in (
                "popen_ms",
                "first_frame_ms",
                "interactive_echo_ms",
                "first_input_response_ms",
            ):
                results.emit(
                    {
                        "scenario": "startup_" + key,
                        "index": index,
                        "status": "pass",
                        "latency_ms": event[key],
                    }
                )
        print(f"startup {index + 1}/10 {event['status']}", flush=True)


def run_scenario(name, args, fixture, results, *, profile=False):
    root = args.output / (("hotspot-" if profile else "") + name)
    samples = []
    terminal = None
    event = {
        "scenario": ("hotspot_" if profile else "") + name,
        "status": "pass",
        "environment_before": environment(),
    }
    try:
        terminal = Capture(args.binary, root, fixture.config(), debug=profile,
                           perf=profile)
        if profile:
            for kind, enabled in (("record", args.perf_record), ("stat", args.perf_stat)):
                if enabled:
                    samples.append(PerfSample(terminal.process.pid, root, kind))
        ready(terminal)
        event["process_before"] = process_metrics(terminal.process.pid)
        def sink(value):
            results.emit({**value, "scenario": ("hotspot_" if profile else "")
                          + value["scenario"]})
        SCENARIOS[name](terminal, fixture, sink, args.events)
        event["process_after"] = process_metrics(terminal.process.pid)
    except Exception as error:
        event.update(status="fail", error_type=type(error).__name__, error=str(error))
        groups = {"idle": ("idle_input",),
                  "model_wait": ("model_wait_input", "model_wait_buffer", "model_wait_cancel"),
                  "stream": ("stream_input",), "tool_wait": ("tool_wait_input",),
                  "long_history": ("long_history_wheel", "long_history_resize"),
                  "layout": ("layout_split",), "candidates": ("candidate_visible",),
                  "multi_agent": tuple(g for g in RESPONSE_GROUPS if g.startswith("parallel_"))}
        for group in groups[name]:
            key = ("hotspot_" if profile else "") + group
            if not any(e["scenario"] == key for e in results.events):
                now = time.monotonic_ns()
                results.emit({"scenario": key, "index": 0,
                              "start_ns": now, "deadline_ns": now,
                              "status": "prerequisite_failed", "error": str(error)})
    finally:
        event["environment_after"] = environment()
        for sample in samples:
            try:
                result = sample.finish()
            except Exception as error:
                result = {**sample.result, "status": "blocked", "error": str(error)}
            results.emit({**result, "scenario": f"hotspot_perf_{sample.kind}_{name}"})
        if terminal is not None:
            event.update(terminal.finish())
    if event.get("exitcode") != 0 or not event.get("termios_restored"):
        event["status"] = "fail"
    results.emit(event)
    print(f"{event['scenario']}: {event['status']}", flush=True)


def fragment(destination, rows):
    lines = [
        "* UI/启动性能（2026-12-02）",
        "暖文件缓存；每次启动独立进程，2次预热+8次记录。",
        "ready为setup阶段证据与唯一输入回显同时成立。",
        "首帧为VT首次非空绘制；setup累计时间以TUI mount起点计，",
        "与Popen起点分列，日志落盘时间未充当setup执行时间。",
        "每事件起点为PTY写入前monotonic_ns，终点为捕获循环中的可见变化。",
        "分位数采用最近秩；30样本的p99等于最大值。",
        "2秒响应头等待、50ms流块间隔和20秒工具sleep属于注入服务时间。",
        "常规响应采样为info日志；MAGUMU_PERF=1/debug热点另跑。",
        "CPU为/proc tick原值；debug无符号可能限制perf热点栈。",
        "perf record/stat均附着真实宿主PID；CPU函数热点保存perf.data和前20符号。",
        "record上限15秒或场景结束；权限失败标blocked，丢样未知时明确标注。",
        "| 场景 | 状态 | n | p50 ms | p95 ms | p99 ms | 覆盖 |",
        "|------+-----+---+--------+--------+--------+------|",
    ]
    for row in rows:
        lines.append(
            "| "
            + " | ".join(
                str(row.get(key, ""))
                for key in (
                    "scenario",
                    "status",
                    "n",
                    "p50_ms",
                    "p95_ms",
                    "p99_ms",
                    "coverage",
                )
            )
            + " |"
        )
    lines += [
        "原始证据：events.jsonl、fixture.jsonl、各场景terminal.raw/",
        "frames.jsonl/final.screen；失败额外保存failure.screen。",
        "本夹具仅使用隔离HOME/XDG与回环HTTP，真实供应商延迟未测。",
    ]
    (destination / "ui-fragment.org").write_text("\n".join(lines) + "\n")


def self_test():
    assert quantiles([])["n"] == 0
    assert quantiles(list(range(1, 31)))["p95_ms"] == 29
    assert quantiles(list(range(1, 31)))["p99_ms"] == 30
    assert quantiles([4])["coverage"] == "n<30"
    assert "cpu_ticks" in process_metrics(os.getpid())
    for path in Path(__file__).parent.glob("performance_ui*.py"):
        ast.parse(path.read_text(), filename=str(path))
    regression_tests()
    print("PASS Python syntax, nearest-rank quantiles, /proc parsing; no timing run")


def regression_tests():
    """合成故障验证；仅启动短测试进程，绝无magumu性能采样。"""
    import io
    import subprocess
    import tempfile
    from types import SimpleNamespace
    from unittest.mock import patch
    from performance_ui_capture import group_members
    from performance_ui_scenarios import (
        agent_switch, cancel_observation, editor_identity, footer_coherent,
        editor_ready, editor_selected,
    )
    import random
    import uuid

    with tempfile.TemporaryDirectory(prefix="magumu-ui-fault-") as directory:
        root = Path(directory)
        before = len(list(Path("/proc/self/fd").iterdir()))
        try:
            Capture(root / "missing-binary", root / "failed-spawn", {})
            raise AssertionError("missing binary accepted")
        except FileNotFoundError:
            pass
        assert len(list(Path("/proc/self/fd").iterdir())) == before

        dummy = SimpleNamespace(root=root, raw=io.StringIO(), frames=io.StringIO(),
            process=SimpleNamespace(poll=lambda: None), visible=lambda: "unrelated",
            send=lambda _: None, pump=lambda: None,
            snapshot=lambda: {"runs": {"7": {"state": "Cancelled"}}})
        events = []

        def no_frame():
            return cancel_observation(dummy, 7, timeout=0.002)

        try:
            Capture.attempt(dummy, events.append, "model_wait_cancel", 0, no_frame)
            raise AssertionError("Journal-only cancellation accepted")
        except TimeoutError:
            pass
        assert events[0]["status"] == "timeout"
        assert events[0]["journal_end_ns"] is not None
        assert events[0]["vt_end_ns"] is None
        assert events[0]["deadline_ns"] > events[0]["start_ns"]
        results = Results(root)
        results.emit(events[0])
        row = next(r for r in results.report() if r["scenario"] == "model_wait_cancel")
        assert row["status"] == "fail" and row["n"] == 0

        def failed_precondition():
            raise AssertionError("injected prerequisite")

        for code, expected in ((None, "prerequisite_failed"), (9, "process_exit")):
            dummy.process = SimpleNamespace(poll=lambda: code)
            try:
                Capture.attempt(dummy, events.append, "idle_input", 1,
                                failed_precondition)
            except AssertionError:
                pass
            assert events[-1]["status"] == expected

        stamps = []
        def frame():
            if not stamps:
                stamps.append(time.monotonic_ns())
                return stamps[0]
            return None
        journals = iter([{}, {"runs": {"7": {"state": "Cancelled"}}}])
        dummy.process = SimpleNamespace(poll=lambda: None)
        dummy.pump = frame
        dummy.snapshot = lambda: next(journals)
        screens = iter(["before", "Run #7 · Cancelled"])
        dummy.visible = lambda: next(screens)
        value = cancel_observation(dummy, 7, timeout=0.1)
        assert value["vt_end_ns"] == stamps[0] == value["end_ns"]
        assert value["journal_end_ns"] >= stamps[0]

        seed = uuid.uuid4().int
        rng = random.Random(seed)
        for case in range(32):
            ids = sorted(rng.sample(range(1, 10**8), 3))
            agents = [{"id": i, "name": "Agent_" + rng.randbytes(6).hex(),
                       "model": "provider/" + rng.randbytes(6).hex(), "current": i}
                      for i in ids[:2]]
            state = {"selected": 1, "drafts": {a["id"]: "" for a in agents},
                     "footer": 1, "leak": ""}
            nav = SimpleNamespace(snapshot=lambda: {"agents": {str(a["id"]): a
                                                               for a in agents}})

            def tabs(selected):
                return "│" + " ".join(
                    f"{'●' if i == selected else '○'} 输入 {a['id']}"
                    for i, a in enumerate(agents)) + " │"

            def footer(agent):
                return f" [INSERT] {agent['name']}  {agent['model']} · thinking model · tmp"

            def visible():
                other = agents[1 - state["selected"]]
                return (f"sidebar: {other['name']} · {other['model']} ·\n"
                        + tabs(state["selected"]) + "\n"
                        + state["drafts"][agents[state["selected"]]["id"]]
                        + state["leak"] + "\n" + footer(agents[state["footer"]]))

            nav.visible = visible
            assert editor_identity(nav, agents) is agents[1], (seed, case)
            assert footer_coherent(nav, agents[1]), (seed, case)
            for malformed in (
                "", tabs(1) + "\n" + tabs(1), tabs(1).replace("○", "●"),
                tabs(1).replace("●", "○"), f"● 输入 {ids[2]}",
                f"sidebar ● 输入 {ids[1]}",
                f"│ quoted ● 输入 {ids[1]} user body │",
                f"● 输入 {ids[1]} trailing prose",
            ):
                nav.visible = lambda: malformed + "\n" + footer(agents[1])
                try:
                    editor_identity(nav, agents)
                except AssertionError:
                    pass
                else:
                    raise AssertionError(("false input identity", seed, case, malformed))
            nav.visible = lambda: footer(agents[1])
            assert editor_identity(nav, agents, pending=True) is None
            assert editor_ready(nav, agents) is False
            assert editor_selected(nav, agents, agents[1]) is False
            nav.visible = visible

            def measure(key, predicate, label):
                source = state["selected"]
                target = 0 if key.endswith(b"A") else 1
                assert target != source, (seed, case)
                assert predicate() is False, ("switch pending", seed, case)
                state["selected"] = target
                assert predicate() is False, ("stale footer", seed, case)
                state["footer"] = target
                state["leak"] = state["drafts"][agents[source]["id"]]
                assert predicate() is False, ("source draft leak", seed, case)
                state["leak"] = ""
                expected = state["drafts"][agents[target]["id"]]
                if expected:
                    state["drafts"][agents[target]["id"]] = ""
                    assert predicate() is False, ("missing target draft", seed, case)
                    state["drafts"][agents[target]["id"]] = expected
                assert predicate(), (label, seed, case)
                return {"start_ns": 1, "deadline_ns": 10, "end_ns": 2, "latency_ms": 1}

            nav.measure = measure
            nav.attempt = lambda sink, scenario, index, operation: sink(operation())
            drafts, switches = {}, []
            for index in range(30):
                draft = "DRAFT_" + rng.randbytes(12).hex()
                state["drafts"][agents[state["selected"]]["id"]] = draft
                agent_switch(nav, switches.append, "parallel_agent_switch", index,
                             draft, drafts, 2)
            assert [s["target_agent"] for s in switches] == ids[:2] * 15, (seed, case)

        original = subprocess.Popen
        child_file = root / "child.pid"
        child = ("import os,signal,time;"
                 "signal.signal(signal.SIGTERM,signal.SIG_IGN);"
                 "signal.signal(signal.SIGHUP,signal.SIG_IGN);"
                 f"open({str(child_file)!r},'w').write(str(os.getpid()));"
                 "time.sleep(60)")
        parent = ("import subprocess,sys,time,pathlib;"
                  f"subprocess.Popen([sys.executable,'-c',{child!r}]);"
                  f"p=pathlib.Path({str(child_file)!r});"
                  "\nwhile not p.exists(): time.sleep(.005)")

        def spawn(_command, **kwargs):
            return original([sys.executable, "-c", parent], **kwargs)

        with patch("performance_ui_capture.subprocess.Popen", side_effect=spawn):
            terminal = Capture(sys.executable, root / "orphan-case", {})
        terminal.process.wait(timeout=3)
        cleanup = terminal.finish()["group_cleanup"]
        assert cleanup["forced_kill"], cleanup
        assert all(p["state"] == "Z" for p in group_members(terminal.process.pid))
        assert len(list(Path("/proc/self/fd").iterdir())) == before
        with patch("performance_ui_capture.subprocess.Popen",
                   side_effect=FileNotFoundError("synthetic missing perf")):
            sample = PerfSample(os.getpid(), root)
        result = sample.finish()
        assert result["status"] == "blocked" and result["exitcode"] is None
        assert sample.command[sample.command.index("-p") + 1] == str(os.getpid())
        assert sample.command[-2:] == ["sleep", "15"]
        assert "dwarf" in sample.command and "cycles:u" in sample.command
    print("PASS fault regression: spawn fd cleanup, orphan SIGKILL, failed event "
          "retention, Journal/VT split, 30 alternating identity/draft switches")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=os.environ.get("MAGUMU_BIN"))
    parser.add_argument("--snapshot", default=os.environ.get("MAGUMU_SNAPSHOT"))
    parser.add_argument("--output", type=Path, default=DEFAULT_OUTPUT)
    parser.add_argument("--run", action="store_true")
    parser.add_argument("--events", type=int, default=30)
    parser.add_argument("--preflight", action="store_true")
    parser.add_argument(
        "--scenarios", nargs="+", choices=list(SCENARIOS), default=list(SCENARIOS)
    )
    parser.add_argument("--skip-startup", action="store_true")
    parser.add_argument("--hotspots", action="store_true")
    parser.add_argument("--hotspots-only", action="store_true")
    parser.add_argument("--perf-launch-record", action="store_true",
                        help="独立低权限perf launch回退，仅profile")
    parser.add_argument("--observer-calibration", type=Path, metavar="JOURNAL",
                         help="单独校准增量Journal观察器成本，非产品延迟")
    parser.add_argument("--perf-stat", action="store_true")
    parser.add_argument("--perf-record", action="store_true",
                        help="独立热点轮真实宿主PID的15秒CPU函数采样")
    args = parser.parse_args()
    if not args.run:
        self_test()
        return 0
    if args.hotspots_only:
        args.hotspots = True
        args.skip_startup = True
    if args.perf_launch_record and (args.perf_record or args.perf_stat):
        parser.error("launch mode is isolated from attach/stat sampling")
    if (args.perf_record or args.perf_stat) and not args.hotspots:
        parser.error("--perf-record/--perf-stat require --hotspots")
    if args.binary is None or not args.binary.is_file():
        parser.error("--run requires frozen --binary or MAGUMU_BIN")
    if not args.snapshot:
        parser.error("--run requires newly frozen --snapshot or MAGUMU_SNAPSHOT")
    if args.events < 30 and not (args.preflight and 2 <= args.events <= 3):
        parser.error("each response scenario requires at least 30 events")
    args.binary = args.binary.resolve()
    binary_proof = verify_frozen_binary(args.binary)
    args.output.mkdir(parents=True, exist_ok=True)
    if (args.output / "manifest.json").exists():
        parser.error("output already contains a run; choose a fresh --output")
    manifest = {
        "command": [sys.executable, *sys.argv],
        "snapshot": args.snapshot,
        "binary": str(args.binary),
        "binary_proof": binary_proof,
        "sha256": hashlib.sha256(args.binary.read_bytes()).hexdigest(),
        "environment": environment(),
        "events_per_scenario": args.events,
        "preflight": args.preflight,
        "startup": "untested" if args.skip_startup else "requested",
        "hotspots": "requested" if args.hotspots else "untested",
        "perf_stat": "requested" if args.perf_stat else "untested",
        "perf_record": "requested" if args.perf_record else "untested",
    }
    (args.output / "manifest.json").write_text(json.dumps(manifest, indent=2))
    if args.observer_calibration:
        calibrate_snapshot_observer(args.observer_calibration,
                                    args.output / "observer-calibration.json")
        return 0
    if args.perf_launch_record:
        fixture = Fixture(args.output / "fixture.jsonl")
        try:
            summary = launch_profile_fallback(args.binary, args.output, fixture)
            manifest.update(mode="profile_launch_only", exitcode=0,
                            launch_status=summary["status"])
            (args.output / "manifest.json").write_text(json.dumps(manifest, indent=2))
        finally:
            fixture.close()
        return 0
    results = Results(args.output)
    fixture = Fixture(args.output / "fixture.jsonl")
    try:
        if not args.skip_startup:
            startup(args.binary, args.output, fixture, results)
        if not args.hotspots_only:
            for name in args.scenarios:
                run_scenario(name, args, fixture, results)
        if args.hotspots:
            for name in args.scenarios:
                run_scenario(name, args, fixture, results, profile=True)
    finally:
        fixture.close()
        observed = {event["scenario"] for event in results.events}
        for group in RESPONSE_GROUPS:
            if group not in observed:
                results.emit({"scenario": group, "status": "untested",
                              "reason": "scenario omitted or prerequisite failed"})
        rows = results.report()
        fragment(args.output, rows)
    exitcode = int(any(row["status"] == "fail" for row in rows))
    manifest["exitcode"] = exitcode
    manifest["environment_after"] = environment()
    (args.output / "manifest.json").write_text(json.dumps(manifest, indent=2))
    return exitcode


if __name__ == "__main__":
    raise SystemExit(main())
