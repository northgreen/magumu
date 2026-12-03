"""本地 LSP framing 替身；可控模式用于协议及进程回收验收。"""

import json
import os
from pathlib import Path
import sys
import time
import threading

control = Path(sys.argv[1]) if len(sys.argv) > 1 else None
events = Path(sys.argv[2]) if len(sys.argv) > 2 else None
mode = control.read_text() if control else "normal"
documents = {}
previous_items = None
previous_id = None
report_count = 0


def record(method, params):
    if events:
        with events.open("a") as stream:
            stream.write(
                json.dumps(
                    {"pid": os.getpid(), "method": method, "params": params}
                )
                + "\n"
            )


def send(value):
    data = json.dumps(dict(jsonrpc="2.0", **value)).encode()
    header = f"Content-Length: {len(data)}\r\n\r\n".encode()
    sys.stdout.buffer.write(header + data)
    sys.stdout.buffer.flush()


def diagnostics(text):
    if "missing" not in text:
        return []
    return [
        {
            "message": "missing",
            "severity": 1,
            "range": {
                "start": {"line": 0, "character": 0},
                "end": {"line": 0, "character": 1},
            },
        }
    ]


def malformed_response():
    payload = {
        "bad_header": b"Content-Length: nope\r\n\r\n",
        "missing_length": b"Content-Type: application/json\r\n\r\n",
        "oversize": b"Content-Length: 4194305\r\n\r\n",
        "bad_json": b"Content-Length: 1\r\n\r\n{",
    }.get(mode)
    if payload is None:
        return False
    sys.stdout.buffer.write(payload)
    sys.stdout.buffer.flush()
    # 保持进程存活，让测试确认错误处理负责回收。
    time.sleep(2)
    return True


record("spawn", {})
if mode == "accounting":
    def consume_cpu():
        while True:
            start = time.thread_time()
            while time.thread_time() - start < 0.02:
                pass
            time.sleep(0.01)

    threading.Thread(target=consume_cpu, daemon=True).start()

while True:
    length = None
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            sys.exit(0)
        if line == b"\r\n":
            break
        key, value = line.decode().split(":", 1)
        if key.lower() == "content-length":
            length = int(value)
    request = json.loads(sys.stdin.buffer.read(length))
    method = request.get("method")
    params = request.get("params", {})
    record(method, params)
    if method == "initialize":
        capabilities = {
            "positionEncoding": "utf-16",
            "textDocumentSync": 1,
            "hoverProvider": True,
            "definitionProvider": True,
            "referencesProvider": True,
            "documentSymbolProvider": True,
        }
        if mode in ("pull", "unchanged_first"):
            capabilities["diagnosticProvider"] = {
                "identifier": "fixture",
                "interFileDependencies": False,
                "workspaceDiagnostics": False,
            }
        send({"id": request["id"], "result": {"capabilities": capabilities}})
    elif method in ("textDocument/didOpen", "textDocument/didChange"):
        document = params["textDocument"]
        text = document.get(
            "text", params.get("contentChanges", [{}])[0].get("text", "")
        )
        items = diagnostics(text)
        documents[document["uri"]] = items
        if mode in ("pull", "unchanged_first"):
            continue
        # 先发旧版本，客户端必须丢弃，再发当前磁盘版本。
        for version, data in (
            (document["version"] - 1, [{"message": "stale"}]),
            (document["version"], items),
        ):
            send(
                {
                    "method": "textDocument/publishDiagnostics",
                    "params": {
                        "uri": document["uri"],
                        "version": version,
                        "diagnostics": data,
                    },
                }
            )
    elif method == "textDocument/diagnostic":
        report_count += 1
        items = documents[params["textDocument"]["uri"]]
        if mode == "unchanged_first":
            result = {"kind": "unchanged", "resultId": "orphan"}
        elif params.get("previousResultId") != previous_id:
            send(
                {
                    "id": request["id"],
                    "error": {"code": -32602, "message": "wrong resultId"},
                }
            )
            continue
        elif items == previous_items:
            result = {"kind": "unchanged", "resultId": f"report-{report_count}"}
        else:
            result = {
                "kind": "full",
                "resultId": f"report-{report_count}",
                "items": items,
            }
        previous_id = result["resultId"]
        previous_items = items
        send({"id": request["id"], "result": result})
    elif "id" in request:
        if method == "textDocument/hover":
            if malformed_response():
                continue
            if mode == "cancel":
                time.sleep(2)
            result = {
                "contents": {"kind": "plaintext", "value": "local symbol"}
            }
        elif method == "textDocument/documentSymbol":
            result = [{"name": "main", "kind": 12}]
        else:
            result = [
                {
                    "uri": params["textDocument"]["uri"],
                    "range": {
                        "start": {"line": 0, "character": 0},
                        "end": {"line": 0, "character": 1},
                    },
                }
            ]
        send({"id": request["id"], "result": result})
