"""本地LSP协议替身：磁盘版本、诊断缓存、畸形帧及真实回收。"""

import json
import os
from pathlib import Path
import sys
import time
from urllib.parse import unquote, urlparse

control = Path(sys.argv[1])
events = Path(sys.argv[2])
mode = control.read_text()
documents = {}
previous_items = None
previous_id = None
report_count = 0


def record(method, params):
    with events.open("a") as stream:
        stream.write(
            json.dumps({"pid": os.getpid(), "method": method, "params": params}) + "\n"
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
        "duplicate_length": b"Content-Length: 1\r\nContent-Length: 1\r\n\r\n{",
    }.get(mode)
    if payload is None:
        return False
    sys.stdout.buffer.write(payload)
    sys.stdout.buffer.flush()
    time.sleep(30)
    return True


record("spawn", {})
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
        if mode == "crash":
            sys.exit(2)
        if mode == "cancel_initialize":
            time.sleep(30)
        capabilities = {
            "positionEncoding": "utf-16",
            "textDocumentSync": 2 if mode == "incremental" else 1,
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
        if mode == "wrong_encoding":
            capabilities["positionEncoding"] = "utf-8"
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
            result = {"kind": "unchanged", "resultId": f"r-{report_count}"}
        else:
            result = {"kind": "full", "resultId": f"r-{report_count}", "items": items}
        previous_id = result["resultId"]
        previous_items = items
        send({"id": request["id"], "result": result})
    elif "id" in request:
        if method == "textDocument/hover":
            if malformed_response():
                continue
            if mode == "cancel":
                time.sleep(30)
            if mode == "source_change":
                path = unquote(urlparse(params["textDocument"]["uri"]).path)
                Path(path).write_text("changed by fixture")
            result = {"contents": {"kind": "plaintext", "value": "local symbol"}}
        elif method == "textDocument/documentSymbol":
            result = [{"name": "main", "kind": 12}]
        else:
            uri = params["textDocument"]["uri"]
            if mode == "outside":
                uri = Path(sys.argv[3]).as_uri()
            result = [
                {
                    "uri": uri,
                    "range": {
                        "start": {"line": 0, "character": 0},
                        "end": {"line": 0, "character": 1},
                    },
                }
            ]
        send({"id": request["id"], "result": result})
