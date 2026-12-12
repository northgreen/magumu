#!/usr/bin/env python3
"""2026 真实 PTY 性能场景，输出参考计量 runner 的业务结果合同。"""

import argparse
import hashlib
import json
import math
import os
import re
import signal
import sys
import tempfile
from contextlib import nullcontext
from pathlib import Path

from performance_pressure import cpu_pressure
from performance_sqlite import SQLiteFacts

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "packages/app/tests"))


def quantile(values, percentile):
    """采用最近秩，保留每次独立运行的分位数。"""
    ordered = sorted(values)
    return ordered[math.ceil(len(ordered) * percentile / 100) - 1]


def summarize(name, samples, limit=None):
    """将可见端点的纳秒样本转换为具名指标。"""
    metrics = []
    for statistic, percentile in (("p50", 50), ("p95", 95), ("p99", 99)):
        metric = {
            "id": f"{name}.{statistic}",
            "unit": "ns",
            "statistic": statistic,
            "value": quantile(samples, percentile),
            "resolution_ns": 10_000_000,
            "reference_unit": "Us",
            "sample_key": name,
            "sample_count": len(samples),
        }
        if limit is not None and statistic == "p95":
            metric["absolute_limit_ns"] = limit
        metrics.append(metric)
    metrics.append(
        {
            "id": f"{name}.max",
            "unit": "ns",
            "statistic": "max",
            "value": max(samples),
            "resolution_ns": 10_000_000,
            "reference_unit": "Us",
            "sample_key": name,
            "sample_count": len(samples),
        }
    )
    return metrics


def footer(terminal, name):
    """页脚身份与输入模式同时确认，避免旧视图充当测量终点。"""
    line = terminal.visible().splitlines()[-1].lstrip()
    return line.startswith(f"[edit] {name} ")


def draft_visible(terminal, name, text):
    """要求完整草稿出现在真实终端光标行。"""
    if not footer(terminal, name):
        return False
    screen = terminal.screen
    line = "".join(
        screen.buffer[screen.cursor.y][x].data for x in range(screen.columns)
    )
    return line.strip() == text and screen.cursor.x >= len(text)


def clear_draft(terminal, name, text):
    """只删除已验证的本场景草稿，并确认输入确实为空。"""
    if text:
        terminal.send("\x1b[H" + "\x1b[3~" * len(text))
        terminal.until(
            lambda: draft_visible(terminal, name, ""), "empty fixture draft"
        )


def type_samples(terminal, name, count, prerequisite):
    """每次只发送一个真实按键，测量到完整草稿可见。"""
    samples = []
    text = ""
    for index in range(count):
        if not prerequisite():
            raise AssertionError("sampling prerequisite expired")
        if len(text) == 32:
            clear_draft(terminal, name, text)
            text = ""
        key = chr(ord("a") + index % 26)
        text += key
        result = terminal.measure(
            key.encode(),
            lambda text=text: draft_visible(terminal, name, text),
            "complete draft and editor identity",
            timeout=5,
        )
        samples.append(result["end_ns"] - result["start_ns"])
        if hasattr(terminal, "resource_samples"):
            record_resources(terminal)
    clear_draft(terminal, name, text)
    return samples


def record_resources(terminal):
    """在计时之外观察真实宿主驻留内存、线程与描述符。"""
    root = Path(f"/proc/{terminal.process.pid}")
    fields = dict(line.split(":", 1) for line in
                  (root / "status").read_text().splitlines() if ":" in line)
    values = {
        "host_rss": int(fields["VmRSS"].split()[0]) * 1024,
        "host_threads": int(fields["Threads"]),
        "host_fds": len(list((root / "fd").iterdir())),
    }
    for key, value in values.items():
        terminal.resource_samples.setdefault(key, []).append(value)


def running(terminal):
    """权威快照仅用于采样前提，完整画面决定响应终点。"""
    return [
        agent
        for agent in terminal.snapshot().get("agents", {}).values()
        if agent.get("current") is not None
    ]


def wheel_samples(terminal, count):
    """向上滚动固定长文本，通过原始行锚点验证位移。"""

    def anchor():
        matches = re.findall(r"LINE_(\d{4})", terminal.visible())
        return int(matches[0]) if matches else None

    samples = []
    terminal.until(lambda: anchor() is not None, "history line anchor")
    for _ in range(count):
        before = anchor()
        if before is None or before == 0:
            raise AssertionError("history exhausted before wheel sampling")
        event = terminal.measure(
            b"\x1b[<64;50;10M",
            lambda before=before: anchor() is not None and anchor() < before,
            "historical line anchor moved",
            timeout=5,
        )
        samples.append(event["end_ns"] - event["start_ns"])
    terminal.send("\x17i")
    return samples


def switch_samples(terminal, agents, count):
    """切换默认会话及伴随输入，要求新的页脚和空草稿同步可见。"""
    samples = []
    index = 1
    for _ in range(count):
        if len(running(terminal)) != 2:
            raise AssertionError("two running agents required for switching")
        target = 1 - index
        payload = b"\x1b[1;3A" if target == 0 else b"\x1b[1;3B"
        event = terminal.measure(
            payload,
            lambda target=target: draft_visible(terminal, agents[target]["name"], ""),
            "selected agent and empty draft",
            timeout=5,
        )
        samples.append(event["end_ns"] - event["start_ns"])
        index = target
    return samples


def first_reply_samples(terminal, fixture, count):
    """计量真实回环HTTP与生产提交到唯一首块可见，逐轮保留请求关联。"""
    values = []
    for index in range(count):
        token = f"PERF_idle_first_reply_{index:04}"
        payload = ("\x1b[200~" + token + "\x1b[201~\r").encode()
        event = terminal.measure(
            payload, lambda token=token: "DONE_" + token in terminal.visible(),
            "actual HTTP first response visible", timeout=15,
        )
        if not fixture.has(token, "request"):
            raise AssertionError("visible response lacks actual HTTP request")
        values.append(event["end_ns"] - event["start_ns"])
        terminal.until(lambda: not running(terminal),
                       "first response durable completion", timeout=15)
    return values


def exercise(terminal, fixture, count):
    """按空闲、长历史、双流的固定顺序运行真实生产输入路径。"""
    terminal.until(
        lambda: bool(terminal.snapshot().get("agents")),
        "initial agent", timeout=60,
    )
    first = next(iter(terminal.snapshot()["agents"].values()))
    terminal.until(
        lambda: footer(terminal, first["name"]),
        "initial editor ready", timeout=60,
    )
    type_samples(terminal, first["name"], 4, lambda: True)
    samples = {
        "idle_input": type_samples(
            terminal, first["name"], count, lambda: not running(terminal)
        )
    }
    print("scenario: real HTTP first response", file=sys.stderr, flush=True)
    samples["http_first_reply"] = first_reply_samples(
        terminal, fixture, count
    )
    print("scenario: long history", file=sys.stderr, flush=True)
    terminal.submit("PERF_long_baseline")
    terminal.until(
        lambda: "END_PERF_long_baseline" in terminal.visible(),
        "history content rendered",
        timeout=60,
    )
    terminal.until(lambda: not running(terminal), "history request complete")
    terminal.until(
        lambda: "本轮会话已完成" in terminal.visible(),
        "history completion frame published",
    )
    terminal.send("\x1b[<65;60;12M")
    terminal.until(lambda: "END_PERF_long_baseline" in terminal.visible(),
                   "history viewport at bottom")
    samples["history_wheel"] = wheel_samples(terminal, count)
    terminal.submit("PERF_stream_baseline_first")
    terminal.until(lambda: len(running(terminal)) == 1, "first stream")
    terminal.submit("/agent PerfPeer fixture")
    terminal.until(
        lambda: len(terminal.snapshot()["agents"]) == 2, "peer agent created"
    )
    agents = sorted(
        terminal.snapshot()["agents"].values(),
        key=lambda agent: int(agent["id"]),
    )
    terminal.until(
        lambda: "PerfPeer" in terminal.visible(),
        "peer in visible agent directory",
    )
    terminal.send("\x1b[1;3B")
    terminal.until(lambda: footer(terminal, "PerfPeer"), "peer editor selected")
    terminal.submit("PERF_stream_baseline_second")
    tokens = ("PERF_stream_baseline_first", "PERF_stream_baseline_second")
    terminal.until(
        lambda: (
            len(running(terminal)) == 2
            and all(fixture.has(token, "chunk") for token in tokens)
        ),
        "two actual local SSE streams",
        timeout=60,
    )
    print("scenario: dual streams", file=sys.stderr, flush=True)
    samples["dual_input"] = type_samples(
        terminal, "PerfPeer", count, lambda: len(running(terminal)) == 2
    )
    samples["agent_switch"] = switch_samples(terminal, agents, count)
    print("scenario: dual-stream input under backend CPU pressure",
          file=sys.stderr, flush=True)
    name = next(agent["name"] for agent in agents
                if footer(terminal, agent["name"]))
    with cpu_pressure():
        samples["busy_dual_input"] = type_samples(
            terminal, name, count, lambda: len(running(terminal)) == 2
        )
    if not all(
        fixture.has(token, "chunk") and not fixture.has(token, "done")
        for token in tokens
    ):
        raise AssertionError("stream ended before sampling completed")
    return samples


def capture(binary, count, root):
    """复用已有PTY和SSE夹具，任何失败均沿拥有的资源链清理。"""
    from performance_ui_capture import Capture
    from performance_ui_fixture import Fixture

    fixture = Fixture(root / "fixture.jsonl")
    terminal = None
    cleanup = None
    facts = None
    samples = None
    try:
        config = fixture.config()
        config["roles"].append(
            {
                "name": "implementer",
                "system_prompt": "local baseline",
                "tools": [],
            }
        )
        terminal = Capture(
            binary, root / "capture", config, observe_metrics=False
        )
        terminal.resource_samples = {}
        facts = SQLiteFacts(terminal.journal)
        terminal.snapshot = facts.snapshot
        samples = exercise(terminal, fixture, count)
    except BaseException:
        if terminal is not None:
            print(terminal.visible(), file=sys.stderr, flush=True)
        raise
    finally:
        try:
            if terminal is not None:
                if facts is not None:
                    facts.close()
                cleanup = terminal.finish()
        finally:
            fixture.close()
    if cleanup["exitcode"] != 0 or not cleanup["termios_restored"]:
        raise AssertionError(f"terminal cleanup failed: {cleanup}")
    if cleanup["group_cleanup"]["forced_kill"]:
        raise AssertionError("host required forced termination")
    if any(
        item.get("remaining")
        for item in cleanup["group_cleanup"]["session_groups"].values()
    ):
        raise AssertionError("session retained processes")
    cleanup["resource_samples"] = terminal.resource_samples
    return samples, cleanup


def atomic_json(path, value):
    """同目录临时文件原子替换，异常时删除临时副本。"""
    path.parent.mkdir(parents=True, exist_ok=True)
    name = None
    try:
        with tempfile.NamedTemporaryFile(
            mode="w", dir=path.parent, delete=False, encoding="utf-8"
        ) as output:
            name = Path(output.name)
            json.dump(value, output, ensure_ascii=False, allow_nan=False)
            output.write("\n")
        os.replace(name, path)
    finally:
        if name is not None:
            name.unlink(missing_ok=True)


def main():
    """业务生产器只输出性能合同，观察证据限定在隔离临时目录。"""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--samples", type=int, default=100)
    parser.add_argument("--build-profile", default="dev")
    parser.add_argument("--evidence-dir", type=Path)
    options = parser.parse_args()
    if options.samples < 100 or options.samples > 200:
        parser.error("--samples must be in 100..200")
    binary = options.binary.resolve(strict=True)
    digest = hashlib.sha256(binary.read_bytes()).hexdigest()
    result = {
        "schema_version": 1,
        "status": "error",
        "metrics": [],
        "identity": {
            "scenario_revision": "pty-baseline-v2-sqlite",
            "measurement_protocol": "business-samples-v2",
            "workload": {
                "samples": options.samples,
                "history_lines": 1200,
                "streams": 2,
                "http_first_reply_requests": options.samples,
                "http_history": "fixed sequential turn-count workload",
                "http_response": "one deterministic SSE content chunk per turn",
                "columns": 120,
                "rows": 35,
            },
            "build_profile": options.build_profile,
        },
        "binary_sha256": digest,
        "correctness": {"passed": False},
        "timing": {
            "clock": "monotonic",
            "resolution_ns": 10_000_000,
            "observation_interval_ns": 10_000_000,
        },
    }
    try:
        if options.evidence_dir is not None:
            options.evidence_dir.mkdir(mode=0o700, parents=True, exist_ok=False)
            storage = nullcontext(str(options.evidence_dir))
        else:
            storage = tempfile.TemporaryDirectory(
                prefix="magumu-perf-scenario-"
            )
        with storage as tmp:
            samples, _cleanup = capture(binary, options.samples, Path(tmp))
        if hashlib.sha256(binary.read_bytes()).hexdigest() != digest:
            raise AssertionError("business binary changed during sampling")
        for name, values in samples.items():
            limit = 50_000_000 if name.endswith("input") else None
            result["metrics"].extend(summarize(name, values, limit))
        result["raw_samples"] = {}
        for name, values in _cleanup["resource_samples"].items():
            unit = "bytes" if name == "host_rss" else "count"
            result["raw_samples"][name] = {"unit": unit, "values": values}
            result["metrics"].append({
                "id": name + ".max", "unit": unit, "statistic": "max",
                "value": max(values), "sample_key": name,
                "sample_count": len(values), "reference_unit": None,
                "resolution": 1, "direction": "lower",
            })
        result.update(status="pass", raw_samples_ns=samples)
        result["correctness"] = {
            "passed": True,
            "local_sse_streams": 2,
            "terminal_restored": True,
            "processes_reaped": True,
        }
    except (Exception, KeyboardInterrupt) as error:
        result["error"] = {"type": type(error).__name__, "message": str(error)}
    atomic_json(options.output, result)
    return 0 if result["status"] == "pass" else 4


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(130))
    raise SystemExit(main())
