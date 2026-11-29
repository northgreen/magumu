"""独立Phase6对端：内容、分页循环、超大帧、坏JSON及非法Schema。"""

import base64
import binascii
import json
from pathlib import Path
import struct
import sys
import zlib

root = Path(sys.argv[1])
mode = sys.argv[2]


def png():
    def chunk(kind, value):
        return (
            struct.pack(">I", len(value))
            + kind
            + value
            + struct.pack(">I", binascii.crc32(kind + value) & 0xFFFFFFFF)
        )

    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", 2, 1, 8, 2, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(b"\x00\xff\x00\x00\x00\xff\x00"))
        + chunk(b"IEND", b"")
    )


image = png()
(root / "expected.png").write_bytes(image)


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
                "serverInfo": {"name": "evidence-peer", "version": "1"},
            },
        )
    elif method == "tools/list":
        with (root / "pages").open("a") as output:
            output.write("page\n")
        if mode == "oversized":
            print("x" * (16 * 1024 * 1024 + 1), flush=True)
        elif mode == "malformed":
            print("{this-is-not-json}", flush=True)
        else:
            schema = {"type": "object", "properties": {}, "additionalProperties": False}
            if mode == "schema":
                schema["oneOf"] = "invalid-schema-array"
            result = {"tools": [{"name": "probe", "inputSchema": schema}]}
            if mode == "cursor":
                if request.get("params", {}).get("cursor"):
                    result["tools"] = []
                result["nextCursor"] = "same-cursor"
            send(identifier, result)
    elif method == "tools/call":
        (root / "effect").write_text("called")
        content = [{"type": "text", "text": "first"}]
        if mode == "image":
            content += [
                {
                    "type": "image",
                    "mimeType": "image/png",
                    "data": base64.b64encode(image).decode(),
                }
            ]
        elif mode == "unsupported":
            content += [{"type": "audio", "mimeType": "audio/wav", "data": "AA=="}]
        elif mode == "link":
            content += [
                {
                    "type": "resource_link",
                    "name": "private",
                    "uri": (root / "private.txt").as_uri(),
                }
            ]
        send(
            identifier,
            {
                "content": content,
                "structuredContent": {"nested": {"exact": [1, "原结构", None]}},
                "_meta": {"fixture": {"retained": True}},
                "isError": mode == "error",
            },
        )
    elif method == "resources/read":
        (root / "resource-requested").write_text(request["params"]["uri"])
        send(
            identifier,
            {
                "contents": [
                    {
                        "uri": request["params"]["uri"],
                        "mimeType": "application/octet-stream",
                        "blob": "AA==",
                    }
                ]
            },
        )
    elif method == "prompts/get":
        send(
            identifier,
            {
                "messages": [
                    {
                        "role": "user",
                        "content": {
                            "type": "image",
                            "mimeType": "image/png",
                            "data": base64.b64encode(image).decode(),
                        },
                    }
                ]
            },
        )
