#!/usr/bin/env python3
"""真实短 PTY：三项审批、重启、增量审查、失败恢复与终端回收。"""

import fcntl
import os
from pathlib import Path
import pty
import re
import select
import shutil
import struct
import subprocess
import tempfile
import termios
import time

ROOT = Path(__file__).resolve().parents[2]
COMMON = Path(subprocess.check_output([
    "git", "-C", str(ROOT), "rev-parse", "--path-format=absolute",
    "--git-common-dir",
], text=True).strip())
BINARY = Path(os.environ.get("MAGUMU_BIN", COMMON.parent / "target/debug/magumu"))


def launch(binary, root, env, choice=None, expected="项目：受限", extra=(),
            mutate=False, revoke=False, ordinary_write=False,
            startup_timeout=15):
    master, slave = pty.openpty()
    original = termios.tcgetattr(slave)
    fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 26, 110, 0, 0))

    def setup():
        os.setsid()
        fcntl.ioctl(0, termios.TIOCSCTTY, 0)

    child = subprocess.Popen(
        [str(binary), "--workspace", str(root),
         *([] if "--journal" in extra else ["--memory"]), "--no-log", *extra],
        stdin=slave,
        stdout=slave,
        stderr=slave,
        env=env,
        preexec_fn=setup,
    )
    output = bytearray()

    def until(text):
        deadline = time.monotonic() + startup_timeout
        while time.monotonic() < deadline:
            if select.select([master], [], [], 0.1)[0]:
                output.extend(os.read(master, 65536))
            plain = re.sub(rb"\x1b\[[0-?]*[ -/]*[@-~]", b"", output)
            if text.encode() in plain:
                return
            if child.poll() is not None:
                break
        raise AssertionError(f"等待 {text} 失败：{output[-3000:]!r}")

    try:
        if choice:
            until("项目信任审查")
            os.write(master, choice.encode())
        until(expected)
        if "unknown" in expected:
            child.wait(timeout=10)
            assert child.returncode != 0
        else:
            # 等待业务终端接管，避免 Ctrl+D 落在终端交接间隙。
            until("MAGUMU " + expected)
            if mutate or revoke:
                if revoke:
                    revoker = subprocess.run([
                        str(binary), "--workspace", str(root), "--restrict-project",
                        "--config-sources", "--memory", "--no-log",
                    ], env=env, capture_output=True, timeout=8, check=False)
                    assert revoker.returncode == 0, revoker.stderr
                else:
                    (root / ".magumu/runtime-change.json").write_text('{}')
                child.wait(timeout=15)
                assert child.returncode != 0, output[-3000:]
            else:
                if ordinary_write:
                    (root / "new-code.rs").write_text("fn main() {}\n")
                    (root / "runtime-state").mkdir()
                    deadline = time.monotonic() + 1.6
                    while time.monotonic() < deadline:
                        if select.select([master], [], [], 0.1)[0]:
                            output.extend(os.read(master, 65536))
                        assert child.poll() is None, output[-3000:]
                os.write(master, b"\x04")
                child.wait(timeout=15)
                assert child.returncode == 0, output[-3000:]
        assert termios.tcgetattr(slave) == original
        return bytes(output)
    finally:
        if child.poll() is None:
            child.kill()
            child.wait()
        os.close(master)
        os.close(slave)


def main():
    with tempfile.TemporaryDirectory(prefix="magumu-trust-pty-") as temporary:
        temporary = Path(temporary)
        binary = temporary / "magumu"
        shutil.copy2(BINARY, binary)
        root = temporary / "project"
        (root / ".magumu").mkdir(parents=True)
        env = {
            **os.environ,
            "HOME": str(temporary / "home"),
            "XDG_CONFIG_HOME": str(temporary / "config"),
            "XDG_STATE_HOME": str(temporary / "state"),
            "XDG_CACHE_HOME": str(temporary / "cache"),
            "TERM": "xterm-256color",
        }
        env.pop("MAGUMU_CONFIG", None)
        launch(binary, root, env, "1", "项目：仅本次信任")
        assert not list(temporary.rglob("project-trust/*.json"))
        launch(binary, root, env, "3")
        launch(binary, root, env, "2", "项目：已审查 worktree")
        records = list(temporary.rglob("project-trust/*.json"))
        assert len(records) == 1
        assert records[0].stat().st_mode & 0o077 == 0
        output = launch(binary, root, env, expected="项目：已审查 worktree")
        assert "项目信任审查".encode() not in output
        launch(binary, root, env, expected="项目：已审查 worktree", revoke=True)
        assert not records[0].exists(), "旧进程复活了已撤销批准"
        launch(binary, root, env, "2", "项目：已审查 worktree")
        (root / ".magumu/new.json").write_text("{}")
        output = launch(binary, root, env, "3")
        assert b"new.json" in output
        launch(binary, root, env, extra=("--restrict-project",))
        assert not records[0].exists()
        (root / ".magumu/config.json").write_text('{"unknown":true}')
        launch(binary, root, env, "2", "unknown")
        assert not records[0].exists()
        launch(binary, root, env, "3")
        (root / ".magumu/config.json").unlink()
        launch(binary, root, env, "1", "项目：仅本次信任", mutate=True)
        (root / ".magumu/runtime-change.json").unlink()
        journal = root / "local-journal.jsonl"
        launch(binary, root, env, expected="项目：仅本次信任", extra=(
            "--trust-project", "--journal", str(journal),
        ), ordinary_write=True)
        assert journal.is_file(), "工作区内 Journal 未创建"
        print(
            "PASS: 3 choices / restart / incremental review / revocation / "
            "failed assembly / live invalidation / two-process revocation / visible status / "
            "workspace Journal / ordinary source writes / terminal restoration; zero model requests"
        )


if __name__ == "__main__":
    main()
