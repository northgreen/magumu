"""Independent Streamable HTTP peer; files contain metadata, never tokens."""

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import sys
import threading
import time

root = Path(sys.argv[1])
expected = sys.argv[2]
lock = threading.Lock()
cancelled = threading.Event()


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_args):
        pass

    def record(self, method):
        with lock:
            with (root / "requests.jsonl").open("a") as stream:
                stream.write(
                    json.dumps(
                        {
                            "method": method,
                            "session": self.headers.get("Mcp-Session-Id"),
                            "version": self.headers.get("Mcp-Protocol-Version"),
                            "authorized": self.headers.get("Authorization")
                            == "Bearer " + expected,
                        }
                    )
                    + "\n"
                )

    def reply(self, status, result=None, session=False):
        body = json.dumps(result).encode() if result is not None else b""
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        if session:
            self.send_header("Mcp-Session-Id", "fixture-session-2026")
        self.end_headers()
        if body:
            self.wfile.write(body)
            self.wfile.flush()

    def do_GET(self):
        self.record("GET")
        self.reply(405)

    def do_DELETE(self):
        self.record("DELETE")
        self.reply(204)

    def do_POST(self):
        message = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        method = message["method"]
        self.record(method)
        if self.headers.get("Authorization") != "Bearer " + expected:
            self.reply(401)
            return
        if method.startswith("notifications/"):
            if method == "notifications/cancelled":
                cancelled.set()
                (root / "cancelled").write_text("cancelled")
            self.reply(202)
            return
        identifier = message["id"]
        if method == "initialize":
            result = {
                "protocolVersion": message["params"]["protocolVersion"],
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "independent-http", "version": "1"},
            }
        elif method == "server/discover":
            result = {
                "resultType": "complete",
                "supportedVersions": ["2026-07-28"],
                "ttlMs": 0,
                "cacheScope": "private",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "independent-http", "version": "1"},
            }
        elif method == "tools/list":
            result = {
                "resultType": "complete",
                "tools": [
                    {
                        "name": "echo",
                        "inputSchema": {"type": "object", "properties": {}},
                    }
                ],
            }
        elif method == "tools/call":
            name = message["params"]["name"]
            if name == "sse-ok":
                frame = {"jsonrpc": "2.0", "id": message["id"], "result": {
                    "content": [{"type": "text", "text": "SSE_COMPLETE"}]}}
                body = ("data: " + json.dumps(frame) + "\n\n").encode()
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
                self.wfile.flush()
                return
            if name == "interrupt":
                body = b'data: {"jsonrpc":"2.0"'
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Content-Length", str(len(body) + 128))
                self.send_header("Connection", "close")
                self.end_headers()
                self.wfile.write(body)
                self.wfile.flush()
                self.close_connection = True
                return
            if name == "expire":
                self.reply(404)
                return
            if name == "hang":
                (root / "started").write_text("started")
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Connection", "close")
                self.end_headers()
                self.wfile.flush()
                cancelled.wait(10)
                self.close_connection = True
                return
            result = {"content": [{"type": "text", "text": "HTTP真实结果"}]}
        else:
            self.reply(400)
            return
        self.reply(
            200,
            {"jsonrpc": "2.0", "id": identifier, "result": result},
            session=method == "initialize",
        )


server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
(root / "address").write_text(str(server.server_address[1]))
server.serve_forever()
