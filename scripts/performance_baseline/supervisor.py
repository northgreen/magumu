"""Linux subreaper entry point for one isolated producer execution."""

import ctypes
import json
import math
import os
import signal
import subprocess
import sys
import time

from .processes import SCAN_INTERVAL, OwnedProcesses, process_identity
from .storage import Failure


def enable_subreaper():
    libc = ctypes.CDLL(None, use_errno=True)
    prctl = libc.prctl
    prctl.argtypes = [ctypes.c_int, *([ctypes.c_ulong] * 4)]
    prctl.restype = ctypes.c_int
    if prctl(36, 1, 0, 0, 0) != 0:  # PR_SET_CHILD_SUBREAPER
        raise OSError(ctypes.get_errno(), "PR_SET_CHILD_SUBREAPER failed")
    if process_identity(os.getpid()) is None:
        raise Failure("subreaper requires readable Linux process identity")


def supervise(argv, timeout):
    enable_subreaper()
    cancelled = False

    def cancel(signum, frame):
        nonlocal cancelled
        cancelled = True

    signal.signal(signal.SIGTERM, cancel)
    signal.signal(signal.SIGINT, cancel)
    signal.signal(signal.SIGCHLD, signal.SIG_DFL)
    process = None
    tree = None
    try:
        if cancelled:
            raise Failure("producer cancelled", 130)
        process = subprocess.Popen(argv, start_new_session=True)
        tree = OwnedProcesses(process, os.getpid())
        deadline = time.monotonic() + timeout
        while True:
            if cancelled:
                raise Failure("producer cancelled", 130)
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise Failure("producer exceeded time budget", 6, "incomplete")
            try:
                return process.wait(timeout=min(SCAN_INTERVAL, remaining))
            except subprocess.TimeoutExpired:
                pass
    finally:
        if process is not None:
            if tree is None:
                tree = OwnedProcesses(process, os.getpid())
            tree.cleanup()


def main(argv=None):
    try:
        command, timeout = sys.argv[1:] if argv is None else argv
        command, timeout = json.loads(command), float(timeout)
        if not (
            isinstance(command, list)
            and command
            and all(isinstance(arg, str) for arg in command)
            and math.isfinite(timeout)
            and timeout > 0
        ):
            raise Failure("invalid supervisor arguments", 2)
        code = supervise(command, timeout)
        return code if code >= 0 else 128 - code
    except Failure as error:
        print(str(error), file=sys.stderr, flush=True)
        return error.code
    except (OSError, ValueError, TypeError) as error:
        print(f"supervisor error: {error}", file=sys.stderr, flush=True)
        return 7
