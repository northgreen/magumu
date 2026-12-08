"""Independent minimal MCP peer; stdout is exclusively JSON-RPC."""

import json
from pathlib import Path
import sys

marker = Path(sys.argv[1])
hidden = False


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
                "capabilities": {"tools": {}, "resources": {}, "prompts": {}},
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
                "capabilities": {"tools": {}, "resources": {}, "prompts": {}},
                "serverInfo": {"name": "independent-python-peer", "version": "1"},
            },
        )
    elif method == "tools/list":
        send(
            identifier,
            {
                "resultType": "complete",
                "tools": [] if hidden else [
                    {
                        "name": "echo",
                        "description": "回传文字",
                        "inputSchema": {
                            "type": "object",
                            "$defs": {"flag": {"oneOf": [
                                {"type": "string", "minLength": 1},
                                {"type": "null"}]}},
                            "properties": {"flag": {"$ref": "#/$defs/flag"}},
                            "additionalProperties": False,
                        },
                    }
                ]
            },
        )
    elif method == "resources/list":
        send(identifier, {"resources": [{"uri": "mcp://fixture/note",
            "name": "note", "description": "外部数据"}]})
    elif method == "resources/read":
        send(identifier, {"contents": [{"uri": request["params"]["uri"],
            "mimeType": "text/plain", "text": "明确选取的资源"}]})
    elif method == "prompts/list":
        send(identifier, {"prompts": [{"name": "review",
            "arguments": [{"name": "subject", "required": True}]}]})
    elif method == "prompts/get":
        send(identifier, {"messages": [{"role": "user", "content": {
            "type": "text", "text": "仅供用户检查：" +
            request["params"].get("arguments", {}).get("subject", "")}}]})
    elif method == "tools/call":
        if request["params"]["name"] == "hang":
            marker.write_text("started")
        else:
            marker.with_suffix(".calls").write_text(request["params"]["name"])
            if request["params"].get("arguments", {}).get("flag") == "remove":
                hidden = True
                print(json.dumps({"jsonrpc": "2.0",
                    "method": "notifications/tools/list_changed"}), flush=True)
            send(identifier, {"content": [{"type": "text", "text": "精确结果😀"}]})
    elif method == "notifications/cancelled":
        marker.write_text("cancelled")
