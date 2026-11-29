import fcntl
import json
import os
import pty
import select
import struct
import subprocess
import sys
import tempfile
import termios
import time
from pathlib import Path

import pyte


def main():
    with tempfile.TemporaryDirectory(prefix="magumu-editor-conflict-") as temporary:
        master, slave = pty.openpty()
        original = termios.tcgetattr(slave)
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 30, 100, 0, 0))
        screen = pyte.Screen(100, 30)
        stream = pyte.ByteStream(screen)
        process = subprocess.Popen(
            [
                sys.executable,
                "-c",
                "import fcntl,os,sys,termios; fcntl.ioctl(0,termios.TIOCSCTTY,0); os.execv(sys.argv[1],sys.argv[1:])",
                sys.argv[1],
                "--exact",
                "external_editor::tests::managed_editor_conflict_restores_terminal_and_preserves_concurrent_draft",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ],
            stdin=slave,
            stdout=slave,
            stderr=slave,
            start_new_session=True,
            env={
                **os.environ,
                "TERM": "xterm-256color",
                "HOME": temporary,
                "XDG_CONFIG_HOME": temporary + "/config",
                "XDG_STATE_HOME": temporary + "/state",
                "XDG_CACHE_HOME": temporary + "/cache",
            },
        )
        raw = bytearray()
        retained = False
        try:
            deadline = time.monotonic() + 30
            while time.monotonic() < deadline:
                if select.select([master], [], [], 0.025)[0]:
                    try:
                        data = os.read(master, 65536)
                    except OSError:
                        break
                    raw.extend(data)
                    stream.feed(data)
                    visible = "\n".join(
                        "".join(screen.buffer[y][x].data for x in range(screen.columns))
                        for y in range(screen.lines)
                    )
                    retained |= "original newer" in visible
                    if b"\x1b[6n" in data:
                        os.write(
                            master,
                            f"\x1b[{screen.cursor.y + 1};{screen.cursor.x + 1}R".encode(),
                        )
                if (
                    process.poll() is not None
                    and not select.select([master], [], [], 0)[0]
                ):
                    break
            assert process.poll() == 0, (process.poll(), raw.decode(errors="replace"))
            assert retained, raw.decode(errors="replace")
            assert termios.tcgetattr(slave)[3] & (
                termios.ICANON | termios.ECHO
            ) == original[3] & (termios.ICANON | termios.ECHO)
            evidence = os.environ.get("MAGUMU_EVIDENCE")
            if evidence:
                directory = Path(evidence)
                directory.mkdir(parents=True, exist_ok=True)
                (directory / "editor-conflict-pty.json").write_text(
                    json.dumps(
                        {
                            "concurrent_managed_buffer_update": True,
                            "stale_editor_write_rejected": True,
                            "original_plus_concurrent_draft_visible": retained,
                            "terminal_restored": True,
                            "exit": process.returncode,
                        },
                        indent=2,
                    )
                )
                (directory / "editor-conflict-pty.raw").write_bytes(raw)
            print(
                "PASS managed editor conflict PTY: revision rejected, concurrent draft retained, terminal restored"
            )
        finally:
            if process.poll() is None:
                process.kill()
                process.wait()
            os.close(master)
            os.close(slave)


if __name__ == "__main__":
    main()
