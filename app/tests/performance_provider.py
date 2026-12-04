"""回环 Responses/Chat SSE，记录精确入站字节与单调时钟审计事件。"""

import hashlib
import json
import sys
import threading
import time
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from performance_prefix import encoded


def read_probe_text(marker, size):
    """大载荷保留在单页内，默认小文件基线保持原样。"""
    prefix = marker + "\n"
    if size <= 256:
        return prefix + "isolated small file 2026-12-02\n" * 8
    # 原文及JSON元数据共同保持在Worker的8192字节完整回传门内。
    # 同时满足fs.read单页16384字符、默认200行，避免测到artifact预览。
    length = min(size, 6000)
    count = (max(0, length - len(prefix)) + 128) // 129
    lines = (
        hashlib.sha512(f"{marker}:{index}".encode()).hexdigest() + "\n"
        for index in range(count)
    )
    return (prefix + "".join(lines))[:length]


class RecordingReader:
    def __init__(self, source):
        self.source = source
        self.chunks = []

    def read(self, *args):
        data = self.source.read(*args)
        self.chunks.append(data)
        return data

    def readline(self, *args):
        data = self.source.readline(*args)
        self.chunks.append(data)
        return data

    def __getattr__(self, name):
        return getattr(self.source, name)


def tool_outputs(body):
    if "messages" in body:
        return [
            item.get("tool_call_id")
            for item in body["messages"]
            if item.get("role") == "tool"
        ]
    return [
        item.get("call_id")
        for item in body.get("input", [])
        if isinstance(item, dict) and item.get("type") == "function_call_output"
    ]


def tool_name(body, wanted):
    names = [
        tool.get("function", tool).get("name") for tool in body.get("tools", [])
    ]
    for candidate in (wanted, "t_" + wanted.encode().hex()):
        if candidate in names:
            return candidate
    raise ValueError(
        f"required real tool {wanted} missing from wire schema: {names}"
    )


def response_frames(protocol, request_id, text=None, call=None):
    if protocol == "chat":
        delta = (
            {"content": text}
            if call is None
            else {
                "tool_calls": [
                    {
                        "index": 0,
                        "id": call["call_id"],
                        "type": "function",
                        "function": {
                            "name": call["name"],
                            "arguments": call["arguments"],
                        },
                    }
                ]
            }
        )
        return [
            encoded(
                {
                    "choices": [
                        {
                            "index": 0,
                            "delta": delta,
                            "finish_reason": "tool_calls" if call else "stop",
                        }
                    ]
                }
            ),
            b"[DONE]",
        ]
    output = (
        call
        if call
        else {
            "type": "message",
            "id": f"msg_{request_id}",
            "role": "assistant",
            "status": "completed",
            "content": [
                {"type": "output_text", "text": text, "annotations": []}
            ],
        }
    )
    return [
        encoded(
            {
                "type": "response.completed",
                "response": {
                    "id": f"resp_{request_id}",
                    "object": "response",
                    "status": "completed",
                    "output": [output],
                },
            }
        )
    ]


class Provider:
    def __init__(
        self, directory, *, protocol="responses", delay=0.01, stream_delay=0.0
    ):
        if (
            protocol not in ("responses", "chat")
            or min(delay, stream_delay) < 0
        ):
            raise ValueError("invalid protocol or negative provider delay")
        self.directory = Path(directory)
        self.directory.mkdir(parents=True, exist_ok=True)
        self.protocol, self.delay, self.stream_delay = (
            protocol,
            delay,
            stream_delay,
        )
        self.records, self.errors, self.calls = [], [], []
        self.lock = threading.RLock()
        self.active = None
        self.observe = dict
        self.context = {}
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), self.handler())
        self.server.daemon_threads = True
        self.server.provider = self
        self.worker = threading.Thread(
            target=self.server.serve_forever, daemon=True
        )

    @property
    def endpoint(self):
        route = (
            "responses" if self.protocol == "responses" else "chat/completions"
        )
        return f"http://127.0.0.1:{self.server.server_port}/v1/{route}"

    def arm(self, marker, rounds, root, size, wait, warmup=False):
        with self.lock:
            self.active = {
                "marker": marker,
                "rounds": rounds,
                "issued": 0,
                "root": str(root),
                "size": size,
                "wait": wait,
            }
            self.context = {"marker": marker, "warmup": warmup}

    def bind(self, **context):
        with self.lock:
            self.context.update(context)

    def save(self, record):
        with self.lock:
            public = {
                key: value
                for key, value in record.items()
                if key not in {"raw", "http"}
            }
            with (self.directory / "requests.jsonl").open("a") as output:
                output.write(json.dumps(public, ensure_ascii=False) + "\n")

    def choose(self, body, record):
        purpose = record["purpose"]
        if purpose != "main":
            record["summary_text"] = (
                f"AUDIT_SUMMARY_{record['id']} historical tool work completed; "
                "continue the pending task."
            )
            return response_frames(
                self.protocol,
                record["id"],
                text=record["summary_text"],
            )
        with self.lock:
            if self.active is None:
                raise ValueError("main request arrived without an armed task")
            active = self.active
            if active["issued"] >= active["rounds"]:
                return response_frames(
                    self.protocol,
                    record["id"],
                    text=f"AUDIT_DONE_{active['marker']}",
                )
            active["issued"] += 1
            call_id = f"perf_{active['marker']}_{active['issued']:03d}"
            root = Path(active["root"])
            tool_kind = getattr(self, "tool_kind", "process.exec")
            source_path = None
            source_marker = None
            arguments = {
                "program": sys.executable,
                "args": [
                    str(Path(__file__).with_name("performance_tool.py")),
                    "--payload",
                    str(root / "payload.txt"),
                    "--event",
                    str(root / f"{call_id}.json"),
                    "--call",
                    call_id,
                    "--size",
                    str(active["size"]),
                    "--wait",
                    str(active["wait"]),
                ],
            }
            if tool_kind == "fs.read":
                call_id = (
                    f"read_{active['marker'].rsplit('_', 1)[-1]}_"
                    f"{active['issued']:03d}"
                )
                source_path = root / f"{call_id}.txt"
                source_marker = f"FS_READ_PROBE_OUTPUT_{call_id}"
                source_path.write_text(
                    read_probe_text(source_marker, active["size"])
                )
                arguments = {"path": str(source_path)}
            call = {
                "type": "function_call",
                "id": "fc_" + call_id,
                "call_id": call_id,
                "name": tool_name(body, tool_kind),
                "arguments": json.dumps(arguments),
                "status": "completed",
            }
            record["emitted_call_id"] = call_id
            self.calls.append(
                {
                    "call_id": call_id,
                    "request_id": record["id"],
                    "event": str(root / f"{call_id}.json"),
                    "tool_kind": tool_kind,
                    "path": str(source_path) if source_path else None,
                    "source_marker": source_marker,
                }
            )
            return response_frames(self.protocol, record["id"], call=call)

    def handler(self):
        owner = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *_args):
                pass

            def handle_one_request(self):
                original = self.rfile
                self.rfile = RecordingReader(original)
                self.arrival_ns = time.monotonic_ns()
                try:
                    super().handle_one_request()
                finally:
                    self.rfile = original

            def do_POST(self):
                self.connection.settimeout(15)
                record = None
                try:
                    record = self.capture()
                    frames = owner.choose(record["json"], record)
                    self.respond(frames, record)
                except (
                    Exception
                ) as error:  # noqa: BLE001 -- HTTP 边界保留格式及协议失败证据
                    owner.errors.append(
                        {"error": repr(error), "at_ns": time.monotonic_ns()}
                    )
                    if record is not None:
                        record["error"] = repr(error)
                    try:
                        self.send_error(500, str(error))
                    except (BrokenPipeError, ConnectionResetError):
                        pass
                finally:
                    if record is not None:
                        record["handler_end_ns"] = time.monotonic_ns()
                        owner.save(record)

            def capture(self):
                raw = self.rfile.read(int(self.headers["Content-Length"]))
                received = time.monotonic_ns()
                body = json.loads(raw)
                with owner.lock:
                    identifier = len(owner.records) + 1
                    purpose = body.get("model", "unknown").rsplit("/", 1)[-1]
                    if purpose not in {"summary", "historian"}:
                        purpose = "main"
                    record = {
                        "id": identifier,
                        "json": body,
                        "raw": raw,
                        "http": b"".join(self.rfile.chunks),
                        "arrival_ns": self.arrival_ns,
                        "received_ns": received,
                        "path": self.path,
                        "purpose": purpose,
                        "observed_tool_call_ids": tool_outputs(body),
                        **owner.context,
                        "simulated_cached_tokens": None,
                        "supplier_cache_measured": False,
                        "token_method": (
                            "byte-based; tokenizer absent; "
                            "provider emits no usage"
                        ),
                        "estimated_input_tokens_bytes_div_4": (len(raw) + 3)
                        // 4,
                    }
                    record["received_wall_ns"] = time.time_ns()
                    record["publication_snapshot"] = owner.observe()
                    owner.records.append(record)
                stem = owner.directory / f"request-{identifier:05d}"
                stem.with_suffix(".body.bin").write_bytes(raw)
                stem.with_suffix(".http.bin").write_bytes(record["http"])
                stem.with_suffix(".json").write_text(
                    json.dumps(body, ensure_ascii=False, indent=2)
                )
                return record

            def respond(self, frames, record):
                record["provider_wait_start_ns"] = time.monotonic_ns()
                time.sleep(owner.delay)
                record["provider_wait_end_ns"] = time.monotonic_ns()
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Connection", "close")
                self.end_headers()
                record["headers_sent_ns"] = time.monotonic_ns()
                record["stream_wait_ns"] = 0
                for frame in frames:
                    started = time.monotonic_ns()
                    time.sleep(owner.stream_delay)
                    record["stream_wait_ns"] += time.monotonic_ns() - started
                    self.wfile.write(b"data: " + frame + b"\n\n")
                    self.wfile.flush()
                    record.setdefault(
                        "first_frame_flushed_ns", time.monotonic_ns()
                    )
                record["response_flushed_ns"] = time.monotonic_ns()
                record["response_bytes"] = sum(
                    len(frame) + 8 for frame in frames
                )
                self.close_connection = True

        return Handler

    def close(self):
        self.server.shutdown()
        self.server.server_close()
        self.worker.join(timeout=3)
        if self.worker.is_alive():
            raise TimeoutError(
                "loopback provider failed to stop within 3 seconds"
            )


@contextmanager
def local_provider(directory, **options):
    provider = Provider(directory, **options)
    provider.worker.start()
    try:
        yield provider
    finally:
        provider.close()
