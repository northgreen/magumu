"""Independent minimal MCP peer; stdout is exclusively JSON-RPC."""

import json
from pathlib import Path
import sys

marker = Path(sys.argv[1])


def send(identifier, result):
    print(
        json.dumps({"jsonrpc": "2.0", "id": identifier, "result": result}), flush=True
    )


for line in sys.stdin:
    request = json.loads(line)
    method = request.get("method")
    identifier = request.get("id")
    if method == "initialize":
        send(
            identifier,
            {
                "protocolVersion": request["params"]["protocolVersion"],
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "independent-python-peer", "version": "1"},
            },
        )
    elif method == "server/discover":
        send(
            identifier,
            {
                "resultType": "complete",
                "supportedVersions": ["2026-07-28"],
                "ttlMs": 0,
                "cacheScope": "private",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "independent-python-peer", "version": "1"},
            },
        )
    elif method == "tools/list":
        send(
            identifier,
            {
                "resultType": "complete",
                "tools": [
                    {
                        "name": "echo",
                        "description": "回传文字",
                        "inputSchema": {"type": "object", "properties": {}},
                    }
                ]
            },
        )
    elif method == "tools/call":
        if request["params"]["name"] == "hang":
            marker.write_text("started")
        else:
            send(identifier, {"content": [{"type": "text", "text": "精确结果😀"}]})
    elif method == "notifications/cancelled":
        marker.write_text("cancelled")
