#!/usr/bin/env python3
"""2026：真实应用恢复旧记录，再核验Responses故障和原生MCP共同落盘。"""

import argparse
import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import threading
import time

SECRET = "NETWORK_RUNTIME_CREDENTIAL_2026"
BAD_TYPE = "foreign.invalid_event"


class Peer(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_args):
        pass

    def reply(
        self, status, body=b"", content_type="application/json", headers=()
    ):
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        for name, value in headers:
            self.send_header(name, value)
        self.end_headers()
        self.wfile.write(body)
        self.wfile.flush()

    def do_GET(self):
        self.server.mcp_calls.append("GET")
        self.reply(405)

    def do_DELETE(self):
        self.server.mcp_calls.append("DELETE")
        self.reply(204)

    def do_POST(self):
        request = json.loads(
            self.rfile.read(int(self.headers["Content-Length"]))
        )
        assert self.headers["Authorization"] == "Bearer " + SECRET
        if self.path == "/responses":
            self.server.model_calls.append(request)
            values = [
                {"type": "response.created"},
                {"type": BAD_TYPE, "message": SECRET, "detail": "PRIVATE_BODY"},
            ]
            body = "".join(f"data: {json.dumps(value)}\n\n" for value in values)
            self.reply(200, body.encode(), "text/event-stream")
            return
        assert self.path == "/mcp", self.path
        method = request["method"]
        self.server.mcp_calls.append(method)
        if method.startswith("notifications/"):
            self.reply(202)
            return
        if method == "initialize":
            result = {
                "protocolVersion": request["params"]["protocolVersion"],
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "audit-native-peer", "version": "2026"},
            }
        elif method == "tools/list":
            result = {"tools": []}
        else:
            raise AssertionError(method)
        value = {"jsonrpc": "2.0", "id": request["id"], "result": result}
        headers = (("Mcp-Session-Id", "audit-runtime-2026"),)
        self.reply(200, json.dumps(value).encode(), headers=headers)


def seed_records(audit):
    audit.mkdir(parents=True)
    originals = {}
    now = int(time.time() * 1000)
    subjects = ["ConversationTurn", "Task", "Subagent"]
    for identity, tag in enumerate(subjects, 637):
        record = {
            "id": identity,
            "started_ms": now - 2000,
            "finished_ms": now - 1000,
            "start": {
                "purpose": "chat",
                "route": "http",
                "correlation": {
                    "subject": {tag: 3},
                    "project": "0" * 64,
                    "agent": 2,
                    "task": None,
                    "run": 4,
                    "session": 1,
                    "request": identity,
                    "attempt": 1,
                },
                "sent_bytes": None,
            },
            "outcome": "Completed",
            "progress": {
                "send_invoked": True,
                "sent_bytes": 20,
                "status": 200,
                "received_bytes": 30,
                "chunks": 1,
                "phase": "response_body",
            },
            "gap": False,
            "body_parts": 0,
            "body_bytes": 0,
            "content_gap": False,
        }
        path = audit / f"{identity}.json"
        path.write_text(json.dumps(record))
        path.chmod(0o600)
        originals[path] = path.read_bytes()
    return originals


def stage(root, binary, module):
    if module is None:
        return binary
    installation = root / "installation"
    modules = installation / "modules"
    modules.mkdir(parents=True)
    target = installation / binary.name
    shutil.copy2(binary, target)
    library = modules / module.name
    shutil.copy2(module, library)
    runtime = installation / "runtime.lock"
    runtime.touch()
    files = {}
    for path in [target, library, runtime]:
        files[path.relative_to(installation).as_posix()] = {
            "sha256": hashlib.file_digest(
                path.open("rb"), "sha256"
            ).hexdigest(),
            "size": path.stat().st_size,
            "mode": path.stat().st_mode & 0o777,
        }
    manifest = {
        "format": 1,
        "files": files,
        "modules": [
            {
                "name": "magumu_mcp_module",
                "role": "mcp",
                "path": library.relative_to(installation).as_posix(),
                "interface": {
                    "namespace": "composition",
                    "name": "component_module",
                    "major": 2,
                },
            }
        ],
    }
    (installation / "release-manifest.json").write_text(json.dumps(manifest))
    return target


def configuration(server, module):
    base = f"http://127.0.0.1:{server.server_port}"
    value = {
        "execution": {"workers": 2},
        "roles": [
            {"name": "reader", "system_prompt": "PRIVATE_SYSTEM", "tools": []},
        ],
        "network_audit": {
            "capture": {
                "enabled": True,
                "mode": "body",
                "purposes": ["responses", "mcp"],
            },
        },
        "providers": [
            {
                "name": "local",
                "adapter": "openai-responses",
                "endpoint": base + "/responses",
                "api_key_env": "AUDIT_RUNTIME_KEY",
                "models": [{"model": "local-test", "context_length": 32768}],
            }
        ],
    }
    if module:
        value["mcp"] = {
            "servers": {
                "fixture": {
                    "enabled": True,
                    "connection": {
                        "transport": "streamable_http",
                        "settings": {
                            "endpoint": base + "/mcp",
                            "allow_private": True,
                            "bearer_env": "AUDIT_RUNTIME_KEY",
                            "startup_ms": 3000,
                        },
                    },
                }
            }
        }
    return value


def response_snapshot(audit, record):
    parts = audit / "bodies" / str(record["id"])
    response = []
    for path in sorted(parts.iterdir(), key=lambda path: int(path.name)):
        part = json.loads(path.read_text())
        if part["direction"] == "Response":
            response.append(part["json"])
    return json.loads("".join(response))


def verify(root, audit, server, iteration, module):
    records = [json.loads(path.read_text()) for path in audit.glob("*.json")]
    responses = sorted(
        (
            record
            for record in records
            if record["start"]["purpose"] == "responses"
        ),
        key=lambda record: record["id"],
    )
    assert len(responses) == iteration, (
        "HTTP已执行但记录未落盘",
        len(server.model_calls),
        len(responses),
    )
    record = responses[-1]
    assert record["outcome"] == "Protocol", record
    assert record["finished_ms"] is not None
    assert record["progress"]["status"] == 200
    assert record["progress"]["received_bytes"] > 0
    source = record["start"]["correlation"]
    assert source["run"] and source["agent"] and source["session"]
    assert source["subject"]["tag"] == "ConversationTurn", source
    assert source["attempt"] == 1 and source["request"]
    snapshot = response_snapshot(audit, record)["response"]
    assert snapshot["completed"] is False and snapshot["truncated"] is False
    assert [frame["type"] for frame in snapshot["buffer"]] == [
        "response.created",
        BAD_TYPE,
    ]
    assert SECRET not in json.dumps(snapshot)
    logs = (root / "logs" / "diagnostic.jsonl").read_text()
    events = [json.loads(line)["fields"] for line in logs.splitlines()]
    protocol = [
        event
        for event in events
        if event.get("event") == "model_stream_protocol_error"
    ]
    assert len(protocol) == iteration, protocol
    assert protocol[-1]["phase"] == "responses_event"
    assert protocol[-1]["frames"] == 2
    assert protocol[-1]["error_kind"] == "Protocol"
    assert protocol[-1]["client_request_id"]
    assert all(
        marker not in logs
        for marker in (
            SECRET,
            BAD_TYPE,
            "PRIVATE_BODY",
            "PRIVATE_SYSTEM",
            "PRIVATE_PROMPT",
        )
    )
    if module:
        mcp = [
            record
            for record in records
            if record["start"]["purpose"] == "mcp"
        ]
        assert len(mcp) == len(server.mcp_calls), (len(mcp), server.mcp_calls)
        assert all(record["finished_ms"] is not None for record in mcp)
        assert server.mcp_calls.count("initialize") == iteration
        assert server.mcp_calls.count("tools/list") == iteration
    print(
        f"PASS {iteration}: HTTP 200 -> Protocol, metadata + 2 frames, redacted"
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--mcp-module", type=Path)
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    module = args.mcp_module.resolve(strict=True) if args.mcp_module else None
    server = ThreadingHTTPServer(("127.0.0.1", 0), Peer)
    server.model_calls = []
    server.mcp_calls = []
    worker = threading.Thread(target=server.serve_forever, daemon=True)
    worker.start()
    try:
        with tempfile.TemporaryDirectory(
            prefix="magumu-audit-runtime-"
        ) as folder:
            root = Path(folder)
            audit = root / "state" / "magumu" / "network-audit"
            originals = seed_records(audit)
            executable = stage(root, binary, module)
            config = root / "config.json"
            value = configuration(server, module)
            for iteration, mode in enumerate(["best_effort", "required"], 1):
                value["network_audit"]["mode"] = mode
                config.write_text(json.dumps(value))
                environment = {
                    "PATH": os.environ.get("PATH", os.defpath),
                    "LANG": "C.UTF-8",
                    "HOME": str(root / "home"),
                    "XDG_CONFIG_HOME": str(root / "global"),
                    "XDG_STATE_HOME": str(root / "state"),
                    "XDG_CACHE_HOME": str(root / "cache"),
                    "XDG_DATA_HOME": str(root / "data"),
                    "AUDIT_RUNTIME_KEY": SECRET,
                }
                output = subprocess.run(
                    [
                        str(executable),
                        "--headless",
                        "--memory",
                        "--restrict-project",
                        "--workspace",
                        str(root),
                        "--config",
                        str(config),
                        "--log-dir",
                        str(root / "logs"),
                        "--log-level",
                        "debug",
                        "--prompt",
                        "PRIVATE_PROMPT",
                    ],
                    env=environment,
                    capture_output=True,
                    text=True,
                    timeout=45,
                )
                assert output.returncode != 0, output.stdout
                assert len(server.model_calls) == iteration, output.stderr
                verify(root, audit, server, iteration, module)
                for path, original in originals.items():
                    assert path.read_bytes() == original, "旧记录原件被改写"
            if module:
                print(
                    "PASS: native MCP audit session -> host authority -> "
                    "same disk store"
                )
    finally:
        server.shutdown()
        server.server_close()
        worker.join(timeout=3)


if __name__ == "__main__":
    main()
