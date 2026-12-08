#!/usr/bin/env python3
"""最小及全组件真实业务启动，校验控制终端、退出与临时装配回收。"""

import importlib.util
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[3]
spec = importlib.util.spec_from_file_location(
    "project_trust_pty", ROOT / "packages/app/tests/pty_project_trust.py"
)
trust = importlib.util.module_from_spec(spec)
spec.loader.exec_module(trust)


def main():
    with tempfile.TemporaryDirectory(prefix="magumu-dev-run-pty-") as directory:
        temporary = Path(directory)
        project = temporary / "project"
        project.mkdir()
        configuration = temporary / "config.json"
        configuration.write_text(json.dumps({
            "roles": [{"name": "local", "system_prompt": "isolated startup"}],
            "providers": [],
        }))
        environment = {
            **os.environ,
            "HOME": str(temporary / "home"),
            "XDG_CONFIG_HOME": str(temporary / "config"),
            "XDG_STATE_HOME": str(temporary / "state"),
            "XDG_CACHE_HOME": str(temporary / "cache"),
            "TERM": "xterm-256color",
        }
        environment.pop("MAGUMU_CONFIG", None)
        for flags, choice, expected in (
            ("", None, "项目：受限"),
            ("--all", None, "项目：受限"),
            ("--all", "1", "项目：仅本次信任"),
        ):
            wrapper = temporary / "run"
            wrapper.write_text(
                '#!/bin/sh\nexec "'
                + str(ROOT / "scripts/dev-run")
                + '" --no-build '
                + flags
                + ' -- "$@"\n'
            )
            wrapper.chmod(0o700)
            output = trust.launch(
                wrapper,
                project,
                environment,
                choice=choice,
                expected=expected,
                startup_timeout=60,
                extra=("--config", str(configuration))
                + (() if choice else ("--restrict-project",)),
            )
            plain = re.sub(rb"\x1b\[[0-?]*[ -/]*[@-~]", b"", output)
            stage = re.search("临时装配：([^\\r\\n]+)".encode(), plain)[1]
            assert not Path(os.fsdecode(stage)).exists()
            print(
                "PASS: dev-run",
                flags or "minimal",
                "business TUI / foreground input / clean exit / cleanup",
                expected,
            )
        configured = json.loads(configuration.read_text())
        configured["mcp"] = {"servers": {"local": {
            "enabled": False,
            "connection": {"transport": "streamable_http", "settings": {
                "endpoint": "http://127.0.0.1:9/mcp", "allow_private": True,
            }},
        }}}
        configuration.write_text(json.dumps(configured))
        result = subprocess.run([
            str(ROOT / "scripts/dev-run"), "--no-build", "--", "--config",
            str(configuration), "--workspace", str(project), "--headless",
            "--memory", "--restrict-project", "--no-log",
        ], env=environment, capture_output=True, timeout=10, check=False)
        assert result.returncode != 0
        assert b"OfficialModuleMissing" in result.stderr, result.stderr
        assert b"magumu_mcp_module" in result.stderr
        stage = re.search("临时装配：([^\\r\\n]+)".encode(), result.stderr)[1]
        assert not Path(os.fsdecode(stage)).exists()
        print("PASS: explicitly configured MCP requires missing artifact; "
              "temporary assembly reclaimed")


if __name__ == "__main__":
    main()
