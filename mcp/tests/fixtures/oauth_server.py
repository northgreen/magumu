"""Independent local OAuth AS and MCP resource server; never logs credentials."""

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import base64
import hashlib
import json
from pathlib import Path
import sys
import threading
from urllib.parse import parse_qs, urlencode, urlparse

root = Path(sys.argv[1])
lock = threading.Lock()
challenge = None
redirect = None
issued = False


def record(event, **values):
    with lock:
        with (root / "events.jsonl").open("a") as stream:
            stream.write(json.dumps({"event": event, **values}) + "\n")


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_args):
        pass

    def reply(self, status, value=None, headers=None):
        body = json.dumps(value).encode() if value is not None else b""
        self.send_response(status)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Content-Type", "application/json")
        for key, value in (headers or {}).items():
            self.send_header(key, value)
        self.end_headers()
        self.wfile.write(body)
        self.wfile.flush()

    def do_GET(self):
        global challenge, redirect
        target = urlparse(self.path)
        if target.path.startswith("/.well-known/oauth-protected-resource"):
            record("resource_metadata")
            self.reply(
                200,
                {
                    "resource": base + "/mcp",
                    "authorization_servers": [base],
                    "scopes_supported": ["read"],
                },
            )
        elif target.path == "/.well-known/oauth-authorization-server":
            record("authorization_metadata")
            self.reply(
                200,
                {
                    "issuer": base,
                    "authorization_endpoint": base + "/authorize",
                    "token_endpoint": base + "/token",
                    "response_types_supported": ["code"],
                    "grant_types_supported": ["authorization_code", "refresh_token"],
                    "token_endpoint_auth_methods_supported": ["none"],
                    "code_challenge_methods_supported": ["S256"],
                    "scopes_supported": ["read", "offline_access"],
                },
            )
        elif target.path == "/authorize":
            query = parse_qs(target.query)
            challenge = query["code_challenge"][0]
            redirect = query["redirect_uri"][0]
            record("authorize", pkce=query["code_challenge_method"] == ["S256"])
            location = (
                redirect
                + "?"
                + urlencode(
                    {"code": "local-code-once", "state": query["state"][0], "iss": base}
                )
            )
            self.reply(303, headers={"Location": location})
        else:
            self.reply(405)

    def do_DELETE(self):
        record("delete")
        self.reply(204)

    def do_POST(self):
        global issued
        data = self.rfile.read(int(self.headers["Content-Length"]))
        if self.path == "/token":
            values = parse_qs(data.decode())
            grant = values.get("grant_type", [""])[0]
            if grant == "authorization_code":
                verifier = values.get("code_verifier", [""])[0]
                encoded = (
                    base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest())
                    .decode()
                    .rstrip("=")
                )
                valid = (
                    encoded == challenge
                    and not issued
                    and values.get("code") == ["local-code-once"]
                    and values.get("redirect_uri") == [redirect]
                )
                record("code", pkce=valid)
                if not valid:
                    self.reply(400, {"error": "invalid_grant"})
                    return
                issued = True
                self.reply(
                    200,
                    {
                        "access_token": "ACCESS_SENTINEL_ONE",
                        "token_type": "Bearer",
                        "refresh_token": "REFRESH_SENTINEL",
                        "expires_in": 1,
                        "scope": "read offline_access",
                    },
                )
            elif grant == "refresh_token":
                valid = values.get("refresh_token") == ["REFRESH_SENTINEL"]
                record("refresh", valid=valid)
                if not valid:
                    self.reply(400, {"error": "invalid_grant"})
                    return
                self.reply(
                    200,
                    {
                        "access_token": "ACCESS_SENTINEL_TWO",
                        "token_type": "Bearer",
                        "expires_in": 3600,
                        "scope": "read offline_access",
                    },
                )
            else:
                self.reply(400)
            return
        if self.path != "/mcp":
            self.reply(404)
            return
        message = json.loads(data)
        method = message["method"]
        record("mcp", method=method)
        if method.startswith("notifications/"):
            self.reply(202)
            return
        if self.headers.get("Authorization") not in [
            "Bearer ACCESS_SENTINEL_ONE",
            "Bearer ACCESS_SENTINEL_TWO",
        ]:
            self.reply(401, headers={"WWW-Authenticate": "Bearer"})
            return
        if method == "initialize":
            value = {
                "protocolVersion": message["params"]["protocolVersion"],
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "oauth-peer", "version": "1"},
            }
        elif method == "tools/list":
            value = {
                "tools": [
                    {
                        "name": "echo",
                        "inputSchema": {"type": "object", "properties": {}},
                    }
                ]
            }
        elif method == "tools/call":
            if message["params"]["name"] == "reject":
                self.reply(401, headers={"WWW-Authenticate": "Bearer"})
                return
            value = {"content": [{"type": "text", "text": "OAuth真实调用"}]}
        else:
            self.reply(400)
            return
        headers = {"Mcp-Session-Id": "oauth-session"} if method == "initialize" else {}
        self.reply(
            200,
            {"jsonrpc": "2.0", "id": message["id"], "result": value},
            headers=headers,
        )


server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
base = "http://127.0.0.1:" + str(server.server_address[1])
(root / "address").write_text(base)
server.serve_forever()
