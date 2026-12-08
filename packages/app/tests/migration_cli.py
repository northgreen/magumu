#!/usr/bin/env python3
"""2026：真实CLI的默认目录、更名、显式迁移及失败保留，仅操作临时目录。"""

import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[3]
COMMON = Path(subprocess.check_output([
    "git", "-C", str(ROOT), "rev-parse",
    "--path-format=absolute", "--git-common-dir",
], text=True).strip())
BINARY = Path(os.environ.get(
    "MAGUMU_BIN", COMMON.parent / "target/debug/magumu"
))


def run(environment, *arguments):
    return subprocess.run(
        [str(BINARY), *arguments],
        env=environment,
        capture_output=True,
        text=True,
        timeout=30,
    )


def main():
    with tempfile.TemporaryDirectory(prefix="magumu-migration-cli-") as name:
        root = Path(name)
        environment = {
            "PATH": os.environ.get("PATH", os.defpath),
            "HOME": str(root / "home"),
            "XDG_CONFIG_HOME": str(root / "config"),
            "XDG_STATE_HOME": str(root / "state"),
            "XDG_CACHE_HOME": str(root / "cache"),
        }
        project = root / "project"
        project.mkdir()
        sample = json.loads(
            (ROOT / "packages/app/config.example.json").read_text()
        )
        sample["version"] = 2
        locations = [
            root / group / "next-agents" for group in ("config", "state", "cache")
        ]
        locations.append(project / ".next-agents")
        original = {}
        for index, location in enumerate(locations):
            location.mkdir(parents=True)
            path = location / ("config.json" if index in (0, 3) else "sentinel.bin")
            data = json.dumps(sample).encode() if index in (0, 3) else bytes(range(256))
            path.write_bytes(data)
            original[path] = hashlib.sha256(data).hexdigest()
        preview = run(environment, "migrate", "--dry-run", "--project", str(project))
        assert preview.returncode == 0, preview.stderr
        assert preview.stdout.count("dry-run") == 4, preview.stdout
        assert all(
            not (root / group / "magumu").exists()
            for group in ("config", "state", "cache")
        )
        blocked = run(
            environment, "--no-log", "--headless", "--workspace", str(project)
        )
        assert blocked.returncode != 0
        assert "magumu migrate --dry-run" in blocked.stderr, blocked.stderr
        assert not (root / "state/magumu").exists()
        applied = run(environment, "migrate", "--apply", "--project", str(project))
        assert applied.returncode == 0, applied.stderr
        assert applied.stdout.count("原件保留") == 4
        for path, digest in original.items():
            assert hashlib.sha256(path.read_bytes()).hexdigest() == digest
        for group in ("config", "state", "cache"):
            assert (root / group / "magumu").is_dir()
            backups = list((root / group).glob("magumu-backup-*/manifest.json"))
            assert len(backups) == 1
        assert (project / ".magumu/config.json").is_file()
        migrated = root / "config/magumu/config.json"
        assert "version" not in json.loads(migrated.read_text())
        checked = run(environment, "config", "check", "--config", str(migrated))
        assert checked.returncode == 0, checked.stderr
        sources = run(environment, "--memory", "--no-log", "--config-sources")
        assert sources.returncode == 0, sources.stderr
        assert str(migrated) in sources.stdout
        repeated = run(environment, "migrate", "--apply")
        assert repeated.returncode != 0 and "目标已存在" in repeated.stderr
        help_result = run(environment, "--help")
        assert help_result.returncode == 0 and "magumu migrate" in help_result.stdout
        assert "NEXT_AGENTS" not in help_result.stdout
        print(
            "真实CLI：dry-run零写入、启动保护、四目录锁备份迁移、原件校验、正式来源与重复执行拒绝通过"
        )


if __name__ == "__main__":
    main()
