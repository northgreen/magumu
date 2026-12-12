"""Owned background CPU pressure for the explicit PTY interference scene."""

import os
import select
import signal
import subprocess
import sys
from contextlib import contextmanager
from pathlib import Path


@contextmanager
def cpu_pressure():
    """Run a real CPU worker, confirm its CPU ticks, and always reap it."""
    reader, writer = os.pipe()
    code = (
        "import hashlib,os,sys; w=int(sys.argv[1]);"
        "os.write(w,b'R');os.close(w); data=b'load'*4096;"
        "\nwhile True: data=hashlib.sha256(data*2).digest()\n"
    )
    process = None
    try:
        process = subprocess.Popen(
            [sys.executable, "-c", code, str(writer)],
            pass_fds=(writer,),
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
        )
        os.close(writer)
        writer = None
        if not select.select([reader], [], [], 5)[0]:
            raise TimeoutError("CPU pressure worker startup timed out")
        if os.read(reader, 1) != b"R":
            raise RuntimeError("CPU pressure worker did not become ready")
        yield process.pid
        text = Path(f"/proc/{process.pid}/stat").read_text()
        values = text[text.rfind(")") + 2 :].split()
        if int(values[11]) + int(values[12]) == 0:
            raise AssertionError("CPU pressure did not execute")
    finally:
        os.close(reader)
        if writer is not None:
            os.close(writer)
        if process is not None:
            try:
                os.killpg(process.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
            try:
                process.wait(timeout=2)
            except subprocess.TimeoutExpired:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()
