#!/usr/bin/env python3
"""本地发行构件的调试装配验收，所有应用调用保持离线。"""

import json
import os
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parents[3]
SCRIPT = ROOT / "scripts/dev-run"


def invoke(*arguments):
    return subprocess.run(
        [str(SCRIPT), *arguments],
        capture_output=True,
        text=True,
        env={**os.environ, "PYTHONDONTWRITEBYTECODE": "1"},
        check=False,
    )


def main():
    listing = invoke("--list")
    assert listing.returncode == 0, listing.stderr
    expected = json.loads((ROOT / "packages/app/distribution.json").read_text())
    assert len(listing.stdout.splitlines()) == len(expected["modules"])
    for flags, count in [
        ([], 0),
        (["--component", "language"], 1),
        (["--all"], len(expected["modules"])),
    ]:
        outcome = invoke(*flags, "--no-build", "--", "modules", "verify")
        assert outcome.returncode == 0, outcome.stderr
        result = json.loads(outcome.stdout)
        assert result["verified"]
        assert len(result["modules"]) == count
        stage = Path(re.search(r"临时装配：(.*)", outcome.stderr)[1])
        assert not stage.exists(), f"临时装配残留：{stage}"
    forwarded = invoke("--no-build", "--", "--help")
    assert forwarded.returncode == 0
    assert "--trust-project" in forwarded.stdout
    missing = invoke("--component", "missing-component", "--no-build")
    assert missing.returncode != 0
    assert "未知组件" in missing.stderr
    mismatch = subprocess.run(
        [str(SCRIPT), "--no-build", "--", "--help"],
        env={**os.environ, "CARGO_TARGET_DIR": "/tmp/forbidden-target"},
        capture_output=True,
        text=True,
        check=False,
    )
    assert mismatch.returncode != 0
    assert "唯一共享 target" in mismatch.stderr
    print(
        "PASS: list / minimal / selected / all / argv forwarding / "
        "invalid component / shared target / temporary cleanup"
    )


if __name__ == "__main__":
    main()
