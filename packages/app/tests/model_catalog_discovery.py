#!/usr/bin/env python3
"""2026：合成安装验证默认发现、安装冲突、环境目录和纯JSONC覆盖。"""

import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parents[3]
COMMON = Path(subprocess.check_output([
    "git", "-C", str(ROOT), "rev-parse",
    "--path-format=absolute", "--git-common-dir",
], text=True).strip())
BINARY = Path(os.environ.get(
    "MAGUMU_BIN", COMMON.parent / "target/debug/magumu"
))


def install(root, name):
    package = root / name
    data = package / "node_modules/@earendil-works/pi-ai/dist/providers/data"
    data.mkdir(parents=True)
    (package / "package.json").write_text(
        json.dumps(
            {
                "name": "@earendil-works/pi-coding-agent",
                "version": "1.5.2",
                "piConfig": {"configDir": ".custompi"},
            }
        )
    )
    (package / "dist").mkdir()
    executable = package / "dist/cli.js"
    executable.write_text("throw new Error('unknown JS must never run');")
    value = {
        "api": {
            "chat:org/model": {
                "type": "chat",
                "provider": "origin",
                "id": "org/model",
                "contextWindow": 32768,
                "maxTokens": 2048,
            }
        }
    }
    payload = json.dumps(value).encode()
    (data / "origin.json").write_bytes(payload)
    (data / ".manifest.json").write_text(
        json.dumps(
            {
                "schemaVersion": 6,
                "generatedAt": "2026-01-01T00:00:00.000Z",
                "files": {"origin.json": hashlib.sha256(payload).hexdigest()},
            }
        )
    )
    bin_path = root / (name + "-bin")
    bin_path.mkdir()
    (bin_path / "pi").symlink_to(executable)
    return package, bin_path


def main():
    with tempfile.TemporaryDirectory(prefix="magumu-pi-discovery-") as temp:
        root = Path(temp)
        home = root / "home"
        home.mkdir()
        package, first_bin = install(root, "first")
        _, second_bin = install(root, "second")
        agent = home / ".custompi/agent"
        agent.mkdir(parents=True)
        (agent / "models-store.json").write_text(
            json.dumps(
                {
                    "origin": {
                        "lastModified": 1767312000000,
                "models": [{"provider": "origin", "id": "org/model",
                            "contextWindow": 65536, "maxTokens": 2048}],
                    }
                }
            )
        )
        sentinel = root / "command-must-not-run"
        (agent / "models.json").write_text(
            '\ufeff{/* pure JSONC */"providers":{"origin":{'
            '"apiKey":"!touch ' + str(sentinel) + '",'
            '"modelOverrides":{"org/model":{"maxTokens":1024}}}}}'
        )
        output = root / "catalog.json"
        environment = {**os.environ, "HOME": str(home), "PATH": str(first_bin)}
        environment.pop("PI_CODING_AGENT_DIR", None)

        def run(extra=(), env=None, success=True):
            command = [
                str(BINARY),
                "config",
                "models",
                "import-pi",
                "--out",
                str(output),
                *map(str, extra),
            ]
            started = time.monotonic()
            process = subprocess.run(
                command,
                env=env or environment,
                capture_output=True,
                text=True,
                timeout=10,
            )
            assert (process.returncode == 0) == success, process.stderr
            assert not sentinel.exists(), "执行了用户鉴权命令"
            if success:
                value = json.loads(output.read_text())
                assert "!touch" not in output.read_text()
                return value, time.monotonic() - started
            return process

        value, elapsed = run()
        assert value["importer"] == "pi/1.5.2/importer-1"
        metadata = value["entries"][0]["metadata"]
        assert metadata["context_length"] == 65536
        assert metadata["max_output_tokens"] == 1024
        isolated = root / "isolated-agent"
        isolated.mkdir()
        (isolated / "models.json").write_text(
            json.dumps(
                {
                    "providers": {
                        "origin": {
                            "modelOverrides": {"org/model": {"contextWindow": 98304}},
                        }
                    }
                }
            )
        )
        value, _ = run(env={**environment, "PI_CODING_AGENT_DIR": str(isolated)})
        assert value["entries"][0]["metadata"]["context_length"] == 98304
        conflict = {
            **environment,
            "PATH": os.pathsep.join(map(str, [first_bin, second_bin])),
        }
        failure = run(env=conflict, success=False)
        assert "多个 Pi 安装" in failure.stderr
        value, _ = run(["--source", package], conflict)
        assert value["entries"][0]["metadata"]["context_length"] == 32768
        failure = run(
            env={**environment, "PATH": "", "HOME": str(root / "empty")}, success=False
        )
        assert "未发现" in failure.stderr
        print(f"Pi自动发现/覆盖/冲突/隔离通过，单模型导入{elapsed * 1000:.1f}ms")


if __name__ == "__main__":
    main()
