#!/usr/bin/env python3
"""2026：真实PTY验证Lua候选失败不泄漏画面，成功保持Window/Buffer身份"""

import fcntl
import hashlib
import json
import os
from pathlib import Path
import pty
import re
import select
import shutil
import signal
import struct
import subprocess
import tempfile
import termios
import time
import pyte

ROOT = Path(__file__).resolve().parents[3]
COMMON = Path(subprocess.check_output([
    "git", "-C", str(ROOT), "rev-parse",
    "--path-format=absolute", "--git-common-dir",
], text=True).strip())
TARGET = Path(os.environ.get("CARGO_TARGET_DIR", COMMON.parent / "target"))


def main():
    """真实PTY核对候选失败保旧、成功保窗口身份和零Run，隔离临时配置。"""
    with tempfile.TemporaryDirectory(prefix="magumu-ui-candidate-2026-") as temporary:
        root = Path(temporary)
        binary = root / "fixed-host"
        shutil.copy2(
            Path(
                os.environ.get("MAGUMU_PTY_BINARY", TARGET / "debug/magumu")
            ),
            binary,
        )
        digest = hashlib.sha256(binary.read_bytes()).hexdigest()
        config = root / "config.json"
        config.write_text(
            json.dumps(
                {
                    "providers": [],
                    "roles": [
                        {
                            "name": "implementer",
                            "system_prompt": "offline",
                            "tools": [],
                        }
                    ],
                }
            )
        )
        journal = root / "history.jsonl"
        master, slave = pty.openpty()
        original = termios.tcgetattr(slave)
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 160, 0, 0))
        screen = pyte.Screen(160, 40)
        stream = pyte.ByteStream(screen)
        output = bytearray()

        def setup():
            os.setsid()
            fcntl.ioctl(0, termios.TIOCSCTTY, 0)

        process = subprocess.Popen(
            [
                str(binary),
                "--restrict-project",
                "--config",
                str(config),
                "--workspace",
                temporary,
                "--journal",
                str(journal),
                "--no-log",
            ],
            stdin=slave,
            stdout=slave,
            stderr=slave,
            preexec_fn=setup,
            env={
                **os.environ,
                "TERM": "xterm-256color",
                "XDG_CONFIG_HOME": str(root / "config"),
                "XDG_STATE_HOME": str(root / "state"),
                "XDG_CACHE_HOME": str(root / "cache"),
            },
        )

        def visible():
            return "\n".join(
                "".join(screen.buffer[y][x].data for x in range(screen.columns))
                for y in range(screen.lines)
            )

        def until(check, label):
            deadline = time.monotonic() + 20
            while time.monotonic() < deadline:
                if select.select([master], [], [], 0.03)[0]:
                    try:
                        data = os.read(master, 65536)
                        output.extend(data)
                        stream.feed(data)
                    except OSError:
                        pass
                if check():
                    return
                assert process.poll() is None, (
                    label,
                    process.returncode,
                    visible(),
                )
            raise AssertionError((label, visible(), output[-3000:]))

        def command(text, marker):
            # 全局窗口动作回到宿主输入；不把管理命令输入扩展草稿。
            os.write(master, ("\x17i\x1b[200~" + text + " \x1b[201~").encode())
            until(lambda: text in visible(), "管理命令草稿")
            os.write(master, b"\x1b")
            until(lambda: "斜杠命令" not in visible(), "关闭补全")
            os.write(master, b"\r")
            until(lambda: marker in visible(), text)

        def panel_identity(label):
            # 身份只从显式管理页读取；常驻产品标题保持精简。
            command("/buffers", "BUFFERS / WINDOWS")
            pattern = (r"窗口 /[^\n]*PANEL_" + re.escape(label)
                       + r"[^\n]*\n[^\n]*W(\d+)\s+B(\d+)")
            until(lambda: re.search(pattern, visible()), "显式窗口身份")
            match = re.search(pattern, visible())
            assert match is not None, (label, visible())
            identity = match.groups()
            os.write(master, b"\x1b")
            until(lambda: "BUFFERS / WINDOWS" not in visible(), "关闭身份页")
            return identity

        script = root / "panel.lua"
        protocol = (
            ROOT / "packages/tui/tests/fixtures/protocol.lua"
        ).read_text()

        def source(label, fail=False, initial=False):
            body = """
return function(ctx)
    local p = protocol(ctx)
    local buffer = ctx:require('ui.desktop/v4')
        :attach('pty.candidate', 'PANEL_TITLE')
    buffer:update(buffer:revision(), 'UPDATE_LABEL')
    buffer:edit(buffer:revision(), 'EDIT_LABEL')
    local surface = buffer:surface()
    p.call(surface, 'ui.surface/v2', 'commit', {{revision=0, edits={
        {op='Put', node={id=1, geometry={},
            content={kind='Text', runs={{text='SURFACE_LABEL'}}}}},
        {op='Root',id=1}
    }}})
    OPEN_WINDOWS
    __FAIL__
    return ctx:object({
        interface={namespace='pty',name='candidate',major=ctx:integer('1',false)},
        types={},methods={ready={
            arguments=setmetatable({}, {__composition_list=true}),
            output=ctx:variant('composition.shape/v2','Null',{})
        }}
    }, {ready=function() return nil end})
end
"""
            body = body.replace("PANEL_TITLE", "PANEL_" + label)
            body = body.replace("UPDATE_LABEL", "UPDATE_" + label)
            body = body.replace("EDIT_LABEL", "EDIT_" + label)
            body = body.replace("SURFACE_LABEL", "SURFACE_" + label)
            body = body.replace(
                "OPEN_WINDOWS",
                (
                    "buffer:open(false)"
                    if initial
                    else "buffer:open(false); buffer:open(true)" if fail else ""
                ),
            )
            body = body.replace(
                "__FAIL__", "error('UI_CANDIDATE_FAILURE')" if fail else ""
            )
            script.write_text(
                "local protocol=(function()\n" + protocol + "\nend)()\n" + body
            )

        try:
            until(lambda: "MAGUMU" in visible(), "initial frame")
            suffix = ".dylib" if os.uname().sysname == "Darwin" else ".so"
            backend = root / "backend.json"
            backend.write_text(
                json.dumps(
                    {
                        "name": "lua-runtime",
                        "backend": "native",
                        "path": str(
                            TARGET / "debug" / ("libcomposition_language_lua" + suffix)
                        ),
                        "target": {
                            "kind": "backend",
                            "language": "lua",
                            "version": 2,
                        },
                    }
                )
            )
            command("/component load " + str(backend), "组件 lua-runtime 已加载")
            manifest = root / "panel.json"
            manifest.write_text(
                json.dumps(
                    {
                        "name": "ui-candidate",
                        "backend": "lua",
                        "backend_version": 2,
                        "path": str(script),
                        "target": {
                            "kind": "service",
                            "interface": "pty.candidate/v1",
                            "ui": True,
                        },
                        "requires": ["ui.desktop/v4"],
                    }
                )
            )
            source("OLD", initial=True)
            command("/component load " + str(manifest), "EDIT_OLD")
            old_identity = panel_identity("OLD")
            # 保留同一个VT并扩宽，使显式NativeRemote运行错误能完整显示。
            fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 600, 0, 0))
            screen.resize(lines=40, columns=600)
            os.kill(process.pid, signal.SIGWINCH)
            until(lambda: "PANEL_OLD" in visible(), "resize before candidate")
            source("FAILED", fail=True)
            command("/component reload ui-candidate", "UI_CANDIDATE_FAILURE")
            assert "EDIT_OLD" in visible()
            assert "EDIT_FAILED" not in visible()
            assert "SURFACE_FAILED" not in visible()
            assert panel_identity("OLD") == old_identity
            assert "PartialEffects" not in visible()
            source("NEW")
            command("/component reload ui-candidate", "EDIT_NEW")
            assert panel_identity("NEW") == old_identity
            snapshots = [json.loads(line) for line in journal.read_bytes().splitlines()]
            assert all(
                not snapshot.get("runs") for snapshot in snapshots
            ), "UI replacement created a Run"
            assert hashlib.sha256(binary.read_bytes()).hexdigest() == digest
            os.write(master, b"\x04")
            until(lambda: process.poll() is not None, "clean exit")
            assert process.returncode == 0
            assert termios.tcgetattr(slave) == original
            print(
                json.dumps(
                    {
                        "ok": True,
                        "failed_kept_old_screen": True,
                        "successful_same_window_buffer": old_identity,
                        "runs": 0,
                        "fixed_host_sha256": digest,
                    }
                )
            )
        finally:
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()
            os.close(master)
            os.close(slave)


if __name__ == "__main__":
    main()
