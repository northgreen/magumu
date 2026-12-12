"""Owned subprocess logs, cleanup and periodic waiting feedback."""

import json
import sys
import threading
from pathlib import Path

from performance_baseline.processes import run_owned
from performance_baseline.storage import Failure


def progress(message):
    print(f"suite: {message}", file=sys.stderr, flush=True)


def with_environment(argv, environment, python):
    """Apply per-producer settings in an owned child process."""
    return [
        python,
        "-c",
        (
            "import os,sys; os.environ.update(__import__('json').loads("
            "sys.argv[1])); os.execv(sys.argv[2],sys.argv[2:])"
        ),
        json.dumps(environment),
        *argv,
    ]


def attempt_command(argv):
    """Give each collector retry its own cwd beneath the round's TMPDIR."""
    return [
        argv[0],
        "-B",
        "-c",
        (
            "import os,sys,tempfile;"
            "cwd=os.path.realpath(tempfile.mkdtemp(prefix='attempt-'));"
            "os.chdir(cwd);os.environ['TMPDIR']=cwd;"
            "os.execv(sys.argv[1],sys.argv[1:])"
        ),
        *argv,
    ]


def run(argv, log, timeout=1800, *, cwd=None):
    """Keep all output on disk and let the baseline owner reap descendants."""
    log = Path(log)
    log.parent.mkdir(parents=True, exist_ok=True)
    progress(f"waiting: {' '.join(map(str, argv))} ({timeout:g}s limit)")
    stopped = threading.Event()

    def heartbeat():
        while not stopped.wait(15):
            progress(f"waiting; output: {log}")

    worker = threading.Thread(target=heartbeat, daemon=True)
    worker.start()
    try:
        with log.open("wb") as stdout, Path(str(log) + ".stderr").open("wb") as stderr:
            code = run_owned(list(map(str, argv)), stdout, stderr, timeout, cwd=cwd)
        if code:
            raise Failure(
                f"subprocess exited {code}; logs: {log}",
                code if code in (1, 4, 5, 6, 8, 130) else 7,
            )
        return log.read_text(errors="replace")
    finally:
        stopped.set()
        worker.join()
