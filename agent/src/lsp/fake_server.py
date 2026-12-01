"""本地 LSP framing 替身，仅供定向运行验收。"""

import json
import sys


def send(value):
    data = json.dumps(dict(jsonrpc="2.0", **value)).encode()
    sys.stdout.buffer.write(f"Content-Length: {len(data)}\r\n\r\n".encode() + data)
    sys.stdout.buffer.flush()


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
    if method == "initialize":
        send(
            {
                "id": request["id"],
                "result": {
                    "capabilities": {
                        "positionEncoding": "utf-16",
                        "textDocumentSync": 1,
                        "hoverProvider": True,
                        "definitionProvider": True,
                        "referencesProvider": True,
                        "documentSymbolProvider": True,
                    }
                },
            }
        )
    elif method in ("textDocument/didOpen", "textDocument/didChange"):
        document = params["textDocument"]
        text = document.get(
            "text", params.get("contentChanges", [{}])[0].get("text", "")
        )
        items = (
            [
                {
                    "message": "missing",
                    "severity": 1,
                    "range": {
                        "start": {"line": 0, "character": 0},
                        "end": {"line": 0, "character": 1},
                    },
                }
            ]
            if "missing" in text
            else []
        )
        # 先发旧版本，客户端必须丢弃，再发当前磁盘版本。
        for version, diagnostics in (
            (document["version"] - 1, [{"message": "stale"}]),
            (document["version"], items),
        ):
            send(
                {
                    "method": "textDocument/publishDiagnostics",
                    "params": {
                        "uri": document["uri"],
                        "version": version,
                        "diagnostics": diagnostics,
                    },
                }
            )
    elif "id" in request:
        if method == "textDocument/hover":
            result = {"contents": {"kind": "plaintext", "value": "local symbol"}}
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
