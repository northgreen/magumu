"""UI性能专用回环SSE，记录注入等待，拒绝外部Provider。"""

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import re
import sys
import threading
import time


class Fixture:
    """每请求解析最后业务用户消息，避免历史模式污染后续场景。"""

    def __init__(self, destination):
        self.events = []
        self.destination = destination
        self.lock = threading.Lock()
        self.stop = threading.Event()
        fixture = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def do_POST(self):
                size = int(self.headers.get("Content-Length", "0"))
                if size > 8 * 1024 * 1024:
                    self.send_error(413)
                    return
                body = json.loads(self.rfile.read(size))
                fixture.respond(self, body)

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def event(self, **fields):
        value = {"monotonic_ns": time.monotonic_ns(), **fields}
        with self.lock:
            self.events.append(value)
            with self.destination.open("a") as output:
                output.write(json.dumps(value) + "\n")

    def has(self, token, phase):
        with self.lock:
            return any(
                e.get("token") == token and e.get("phase") == phase for e in self.events
            )

    def respond(self, handler, body):
        messages = body.get("messages", [])
        text = next(
            (
                str(m.get("content", ""))
                for m in reversed(messages)
                if m.get("role") == "user"
                and re.search(r"PERF_(wait|stream|tool|long|idle)_\w+",
                              str(m.get("content", "")))
            ),
            "",
        )
        match = re.search(r"PERF_(wait|stream|tool|long|idle)_\w+", text)
        token = match.group() if match else "PERF_idle_fallback"
        mode = token.split("_")[1]
        self.event(
            token=token,
            phase="request",
            request=body,
            injected_header_wait_ms=2000 if mode == "wait" else 0,
        )
        try:
            if mode == "wait" and self.stop.wait(2):
                return
            handler.send_response(200)
            handler.send_header("Content-Type", "text/event-stream")
            handler.end_headers()
            self.event(token=token, phase="headers")
            if mode == "tool" and messages[-1].get("role") != "tool":
                self.tool(handler, body, token)
            elif mode == "stream":
                for index in range(2400):
                    self.emit(handler, {"content": f"{token}_{index:04d} "})
                    self.event(token=token, phase="chunk", index=index)
                    if self.stop.wait(0.05):
                        break
            elif mode == "long":
                text = (
                    "```text\n"
                    + "".join(
                        f"LINE_{i:04d} synthetic long history\n" for i in range(1200)
                    )
                    + f"```\nEND_{token}"
                )
                self.emit(handler, {"content": text})
            else:
                self.emit(handler, {"content": f"DONE_{token}"})
            handler.wfile.write(b"data: [DONE]\n\n")
            handler.wfile.flush()
            self.event(token=token, phase="done")
        except (BrokenPipeError, ConnectionResetError):
            self.event(token=token, phase="client_cancelled")

    @staticmethod
    def emit(handler, delta):
        value = {"choices": [{"delta": delta}]}
        handler.wfile.write(("data: " + json.dumps(value) + "\n\n").encode())
        handler.wfile.flush()

    def tool(self, handler, body, token):
        candidates = {"process.exec", "t_" + b"process.exec".hex()}
        name = next(
            t["function"]["name"]
            for t in body["tools"]
            if t["function"]["name"] in candidates
        )
        code = (
            "import time;print('TOOL_BEGIN',flush=True);"
            "time.sleep(20);print('TOOL_DONE',flush=True)"
        )
        self.emit(
            handler,
            {
                "tool_calls": [
                    {
                        "index": 0,
                        "id": token,
                        "type": "function",
                        "function": {
                            "name": name,
                            "arguments": json.dumps(
                                {"program": sys.executable, "args": ["-c", code]}
                            ),
                        },
                    }
                ]
            },
        )
        self.event(token=token, phase="tool_emitted", injected_tool_service_ms=20000)

    def config(self):
        return {
            "roles": [
                {
                    "name": "fixture",
                    "system_prompt": "UI audit",
                    "tools": ["process.exec"],
                    "execute": True,
                    "confirm_write": True,
                }
            ],
            "providers": [
                {
                    "name": "local",
                    "adapter": "openai-chat-completions",
                    "endpoint": f"http://127.0.0.1:{self.server.server_port}/v1/chat/completions",
                    "models": [
                        {
                            "name": "test",
                            "model": "test",
                            "context_length": 262144,
                            "max_output_tokens": 16384,
                        }
                    ],
                }
            ],
        }

    def close(self):
        self.stop.set()
        self.server.shutdown()
        self.server.server_close()
        self.thread.join(timeout=3)


def launch_profile_fallback(binary, destination, fixture):
    """perf父进程直接启动app；所有证据与普通UI采样隔离。"""
    import re
    from performance_ui_capture import Capture, PerfSample, find_host_child

    attempts = []
    for event in ("cycles:u", "cpu-clock:u"):
        root = destination / ("launch-" + event.split(":")[0])
        data = root / "perf.data"
        prefix = ("perf", "record", "-F", "99", "-e", event, "-g",
                  "--call-graph", "dwarf", "-o", str(data), "--")
        result = {"event": event, "status": "blocked", "host_pid": None,
                  "mode": "launch", "ordinary_metrics_excluded": True}
        terminal = None
        try:
            terminal = Capture(binary, root, fixture.config(), debug=True,
                               perf=True, prefix=prefix, observe_metrics=False)
            result.update(command=terminal.command, wrapper_pid=terminal.process.pid)
            deadline = time.monotonic() + 3
            while time.monotonic() < deadline:
                terminal.pump()
                host = find_host_child(terminal.process.pid, binary)
                if host is not None:
                    result["host_pid"] = host
                    break
                if terminal.process.poll() is not None:
                    break
            if result["host_pid"] is None:
                raise RuntimeError("perf workload host child not discovered")
            terminal.until(lambda: "MAGUMU" in terminal.visible()
                           and "─" in terminal.visible(), "launch ready", 12)
            sentinel = "PROFILE" + str(time.monotonic_ns())
            terminal.send(sentinel)
            terminal.until(lambda: sentinel in terminal.visible(), "launch input", 3)
            terminal.clear_input()
            terminal.submit("PERF_stream_launchprofile")
            end = terminal.start_ns + 15_000_000_000
            while time.monotonic_ns() < end and terminal.process.poll() is None:
                terminal.pump()
            result["scenario_status"] = "pass"
        except Exception as error:
            result.update(error_type=type(error).__name__, error=str(error))
        finally:
            if terminal is not None:
                try:
                    result.update(terminal.finish())
                except Exception as error:
                    result.update(cleanup_error=str(error), exitcode=None)
        diagnostics = ""
        raw = root / "terminal.raw"
        if raw.exists():
            diagnostics = raw.read_bytes().decode("utf-8", errors="replace")
        (root / "perf-launch.stderr-and-pty.txt").write_text(diagnostics)
        result["perf_data_bytes"] = data.stat().st_size if data.exists() else 0
        if result["perf_data_bytes"]:
            report = PerfSample.__new__(PerfSample)
            report.root, report.data, report.result = root, data, result
            diagnostics += report.report()
        if result["host_pid"] is None:
            result["status"] = "blocked"
        result["permission_evidence"] = [line for line in diagnostics.splitlines()
            if re.search(r"denied|permission|not permitted|perf_event_paranoid", line, re.I)]
        result["lost_sample_evidence"] = [line for line in diagnostics.splitlines()
            if re.search(r"lost|dropped", line, re.I)]
        if not result["lost_sample_evidence"]:
            result["lost_sample_note"] = "丢样计数未提供，情况未知"
        result["symbol_limit"] = "冻结debug映像缺少调试符号，栈和函数名可能缺失"
        stages = []
        log = root / "log/diagnostic.jsonl"
        if log.exists():
            for line in log.read_text().splitlines():
                fields = json.loads(line).get("fields", {})
                if "elapsed_ms" in fields and "stage" in fields:
                    stages.append(fields)
        result["stage_hotspots_only"] = stages
        (root / "launch-result.json").write_text(json.dumps(result, ensure_ascii=False, indent=2))
        attempts.append(result)
        print(f"launch {event}: {result['status']} exit={result.get('exitcode')}", flush=True)
        if result["status"] == "pass":
            break
    summary = {"status": "pass" if any(r["status"] == "pass" for r in attempts)
               else "blocked", "attempts": attempts,
               "function_hotspots": any(r["status"] == "pass" for r in attempts)}
    (destination / "launch-summary.json").write_text(json.dumps(summary, ensure_ascii=False, indent=2))
    lines = ["* 低权限launch热点回退（2026-12-02）",
             "独立profile轮，与普通UI分位数及/proc CPU指标隔离。",
             f"状态：{summary['status']}；CPU函数热点证据：{summary['function_hotspots']}。"]
    if not summary["function_hotspots"]:
        lines.append("未取得CPU函数热点；仅有MAGUMU_PERF阶段耗时，作为stage热点。")
    for result in attempts:
        lines.append(f"** {result['event']}：{result['status']}；退出码 {result.get('exitcode')}")
        for stage in sorted(result["stage_hotspots_only"], key=lambda s: s["elapsed_ms"], reverse=True)[:20]:
            lines.append(f"- {stage.get('event')} / {stage.get('module', '')} / {stage['stage']}：{stage['elapsed_ms']} ms（阶段自身口径）")
    (destination / "launch-hotspots.org").write_text("\n".join(lines) + "\n")
    return summary


def calibrate_snapshot_observer(journal, output, samples=30,
                                *, measure_timing=True):
    """分别记录冷观察器全读与热增量探测；冷指状态，OS缓存保持原状。

    新报告使用独立版本和路径，既有全文校准报告保留原始含义。
    measure_timing=False供合成自测检查计数，跳过时间采样。
    """
    from performance_ui_capture import JournalObserver
    if output.exists():
        raise FileExistsError("保留已有校准报告，请选择新输出路径")
    if samples < 1:
        raise ValueError("samples must be positive")
    warm = JournalObserver(journal)
    warm.snapshot()
    records = []
    for mode in ("cold_observer_full_read", "warm_incremental_probe"):
        for index in range(samples + 2):
            observer = (JournalObserver(journal)
                        if mode.startswith("cold") else warm)
            event = observe_snapshot(observer, measure_timing)
            records.append({"index": index - 2, "warmup": index < 2,
                            "mode": mode, **event})
    output.write_text(json.dumps({
        "status": "pass", "product_latency": False, "format_version": 2,
        "method": "cold observer full parse versus warm incremental probe",
        "cache": "OS cache uncontrolled; cold refers to observer state only",
        "timing_measured": measure_timing,
        "journal": str(journal), "samples": records}, indent=2))


def observe_snapshot(observer, measure_timing):
    """计数按每次观察的实际I/O及成功解析量取差，覆盖generation重置。"""
    before_bytes, before_records = observer.bytes_read, observer.records_parsed
    if measure_timing:
        wall, cpu = time.monotonic_ns(), time.process_time_ns()
    snapshot = observer.snapshot()
    timing = {}
    if measure_timing:
        timing = {"observer_wall_ns": time.monotonic_ns() - wall,
                  "observer_cpu_ns": time.process_time_ns() - cpu}
    return {**timing, "bytes_read": observer.bytes_read - before_bytes,
            "records_parsed": observer.records_parsed - before_records,
            "journal_bytes": observer.path.stat().st_size,
            "parsed_runs": len(snapshot.get("runs", {}))}
