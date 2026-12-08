#!/usr/bin/env python3
"""2026：真实CLI/Reader→目录继承→回环HTTP；身份、预算和错误均可观测。"""

import copy
import http.server
import json
import os
from pathlib import Path
import subprocess
import tempfile
import threading

ROOT = Path(__file__).resolve().parents[3]
COMMON = Path(subprocess.check_output([
    "git", "-C", str(ROOT), "rev-parse",
    "--path-format=absolute", "--git-common-dir",
], text=True).strip())
BINARY = Path(os.environ.get(
    "MAGUMU_BIN", COMMON.parent / "target/debug/magumu"
))
REQUESTS = []
STATUS = 200


class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_args):
        pass

    def do_POST(self):
        body = self.rfile.read(int(self.headers["Content-Length"]))
        REQUESTS.append(json.loads(body))
        if STATUS != 200:
            self.send_response(STATUS)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            self.wfile.write(b'{"error":{"message":"fixture rejection"}}')
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        event = {
            "choices": [
                {"delta": {"content": "catalog-runtime-ok"}, "finish_reason": "stop"}
            ]
        }
        self.wfile.write(
            ("data: " + json.dumps(event) + "\n\n" + "data: [DONE]\n\n").encode()
        )


def main():
    global STATUS
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        with tempfile.TemporaryDirectory(prefix="magumu-model-runtime-") as temp:
            root = Path(temp)
            environment = {
                **os.environ,
                "HOME": temp,
                "XDG_CONFIG_HOME": str(root / "global"),
                "XDG_STATE_HOME": str(root / "state"),
            }
            environment.pop("MAGUMU_CONFIG", None)
            source = root / "pi.json"
            source.write_text(
                json.dumps(
                    [
                        {
                            "provider": "origin",
                            "id": "org/catalog/model",
                            "contextWindow": 32768,
                            "maxTokens": 2048,
                            "reasoning": True,
                        }
                    ]
                )
            )
            catalog = root / "catalog.json"
            subprocess.run(
                [
                    str(BINARY),
                    "config",
                    "models",
                    "import-pi",
                    "--source",
                    str(source),
                    "--out",
                    str(catalog),
                ],
                check=True,
                env=environment,
                capture_output=True,
            )
            model = {
                "model": "org/remote/first",
                "metadata_from": "origin/org/catalog/model",
            }
            provider = {
                "name": "zeta",
                "adapter": "openai-chat-completions",
                "endpoint": f"http://127.0.0.1:{server.server_port}/generate",
                "models": [model],
            }
            second = copy.deepcopy(provider)
            second["name"] = "alpha"
            second["models"] = [{**model, "name": "second", "model": "remote-second"}]
            config = {
                "default_model": "alpha/second",
                "roles": [{"name": "fixture", "system_prompt": "fixture", "tools": []}],
                "catalogs": [{"name": "pi", "path": str(catalog)}],
                "providers": [provider, second],
            }
            path = root / "config.json"

            def run(value, selected=None, journal=None, success=True):
                path.write_text(json.dumps(value))
                before = len(REQUESTS)
                command = [
                    str(BINARY),
                    "--config",
                    str(path),
                    "--headless",
                    "--workspace",
                    temp,
                    "--no-log",
                    "--prompt",
                    "fixture",
                ]
                command += ["--journal", str(journal)] if journal else ["--memory"]
                if selected:
                    command += ["--model", selected]
                output = subprocess.run(
                    command, env=environment, capture_output=True, text=True, timeout=20
                )
                assert (output.returncode == 0) == success, (
                    output.stderr + output.stdout
                )
                assert len(REQUESTS) == before + 1, REQUESTS[before:]
                assert REQUESTS[-1]["max_tokens"] == 2048, REQUESTS[-1]
                return output

            run(config)
            assert REQUESTS[-1]["model"] == "remote-second"
            run(config, "zeta/org/remote/first")
            assert REQUESTS[-1]["model"] == "org/remote/first"
            run(config, "missing/org/model")
            assert REQUESTS[-1]["model"] == "remote-second"
            missing = {**config, "default_model": "missing/default"}
            run(missing)
            assert REQUESTS[-1]["model"] == "org/remote/first"
            for status in [401, 404, 429]:
                STATUS = status
                output = run(config, "zeta/org/remote/first", success=False)
                assert REQUESTS[-1]["model"] == "org/remote/first"
                assert f"HTTP {status}" in output.stderr
            STATUS = 200
            journal = root / "recovery.jsonl"
            run(config, "zeta/org/remote/first", journal=journal)
            run(config, "alpha/second", journal=journal)
            assert REQUESTS[-1]["model"] == "org/remote/first"
            old = json.loads(journal.read_text().splitlines()[-1])
            restored = copy.deepcopy(config)
            restored["providers"] = [second]
            run(restored, journal=journal)
            assert REQUESTS[-1]["model"] == "remote-second"
            new = json.loads(journal.read_text().splitlines()[-1])
            for run_id, record in old["runs"].items():
                assert new["runs"][run_id]["requests"] == record["requests"]
            assert any("缺失" in notice for notice in new["notices"])
            print(f"真实目录/Reader/HTTP/恢复验证通过：{len(REQUESTS)}次回环请求")
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=3)


if __name__ == "__main__":
    main()
