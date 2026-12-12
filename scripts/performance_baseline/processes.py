"""Bounded subprocess cleanup, including Linux descendants in new sessions."""

import errno
import json
import os
import signal
import subprocess
import sys
import threading
import time
from contextlib import contextmanager
from dataclasses import dataclass
from pathlib import Path

from .storage import Failure

SCAN_INTERVAL = 0.02
TERMINATE_GRACE = 1.0
KILL_GRACE = 1.0


@dataclass(frozen=True)
class ProcessIdentity:
    pid: int
    parent: int
    starttime: int
    state: str


def process_identity(pid):
    try:
        raw = Path(f"/proc/{pid}/stat").read_text()
        values = raw[raw.rindex(")") + 2 :].split()
        return ProcessIdentity(pid, int(values[1]), int(values[19]), values[0])
    except (OSError, ValueError, IndexError):
        return None


def same_process(current, owned):
    return (
        current is not None
        and current.pid == owned.pid
        and current.starttime == owned.starttime
    )


def process_snapshot():
    result = {}
    for path in Path("/proc").iterdir():
        if path.name.isdecimal():
            value = process_identity(int(path.name))
            if value is not None:
                result[value.pid] = value
    return result


def signal_owned(owned, signum):
    descriptor = None
    try:
        if hasattr(os, "pidfd_open") and hasattr(signal, "pidfd_send_signal"):
            try:
                descriptor = os.pidfd_open(owned.pid)
            except OSError as error:
                if error.errno not in (errno.ENOSYS, errno.EINVAL):
                    raise
        if not same_process(process_identity(owned.pid), owned):
            return
        if descriptor is not None:
            signal.pidfd_send_signal(descriptor, signum)
        else:
            os.kill(owned.pid, signum)
    except ProcessLookupError:
        pass
    finally:
        if descriptor is not None:
            os.close(descriptor)


@contextmanager
def cleanup_signals():
    previous = {}
    if threading.current_thread() is threading.main_thread():
        for signum in (signal.SIGTERM, signal.SIGINT):
            previous[signum] = signal.signal(signum, signal.SIG_IGN)
    try:
        yield
    finally:
        for signum, handler in previous.items():
            signal.signal(signum, handler)


class OwnedProcesses:
    """Track the isolated subreaper's kernel-owned descendants."""

    def __init__(self, process, owner_pid):
        self.process = process
        self.owner_pid = owner_pid
        owner = process_identity(owner_pid)
        if owner is None or owner_pid != os.getpid():
            raise Failure("subreaper process identity unavailable")
        self.owned = {owner_pid: owner}
        root = process_identity(process.pid)
        if root is not None and root.parent == owner_pid:
            self.owned[root.pid] = root

    def refresh(self):
        snapshot = process_snapshot()
        active = {
            pid: snapshot[pid]
            for pid, identity in self.owned.items()
            if same_process(snapshot.get(pid), identity)
        }
        while True:
            children = {
                pid: identity
                for pid, identity in snapshot.items()
                if pid not in active
                and identity.parent in active
                and identity.starttime >= active[identity.parent].starttime
            }
            if not children:
                break
            active.update(children)
            self.owned.update(children)
        return [
            identity
            for identity in active.values()
            if identity.pid != self.owner_pid and identity.state not in ("Z", "X")
        ]

    def terminate(self):
        root = self.owned.get(self.process.pid)
        if root is not None:
            signal_owned(root, signal.SIGTERM)
        deadline = time.monotonic() + TERMINATE_GRACE
        signalled = set()
        while time.monotonic() < deadline:
            living = self.refresh()
            if not living:
                return
            if self.process.poll() is not None:
                for identity in living:
                    key = (identity.pid, identity.starttime)
                    if key not in signalled:
                        signal_owned(identity, signal.SIGTERM)
                        signalled.add(key)
            time.sleep(SCAN_INTERVAL)

    def cleanup(self):
        with cleanup_signals():
            self.refresh()
            self.terminate()
            deadline = time.monotonic() + KILL_GRACE
            while time.monotonic() < deadline:
                for identity in reversed(self.refresh()):
                    signal_owned(identity, signal.SIGKILL)
                if self.process.poll() is not None and reap_adopted():
                    return
                time.sleep(SCAN_INTERVAL)
            raise Failure("subreaper still owns descendants after cleanup")


def reap_adopted():
    """ECHILD confirms the isolated supervisor has no remaining descendants."""
    while True:
        try:
            pid, _ = os.waitpid(-1, os.WNOHANG)
        except ChildProcessError:
            return True
        if pid == 0:
            return False


def cleanup_group(process):
    with cleanup_signals():
        if os.name == "posix":
            try:
                os.killpg(process.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
        elif process.poll() is None:
            process.terminate()
        try:
            process.wait(timeout=TERMINATE_GRACE)
        except subprocess.TimeoutExpired:
            pass
        if os.name == "posix":
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
        elif process.poll() is None:
            process.kill()
        process.wait(timeout=KILL_GRACE)


def stop_supervisor(process):
    with cleanup_signals():
        if process.poll() is None:
            process.terminate()
        try:
            process.wait(timeout=TERMINATE_GRACE + KILL_GRACE + 3)
        except subprocess.TimeoutExpired as error:
            raise Failure("supervisor cleanup did not finish") from error


def run_owned(argv, stdout, stderr, timeout, *, cwd=None):
    if sys.platform.startswith("linux"):
        entry = (
            "import sys;sys.path.insert(0,sys.argv.pop(1));"
            "from performance_baseline.supervisor import main;"
            "raise SystemExit(main())"
        )
        command = [
            sys.executable,
            "-B",
            "-c",
            entry,
            str(Path(__file__).resolve().parents[1]),
            json.dumps([os.fsdecode(arg) for arg in argv]),
            str(timeout),
        ]
    else:
        command = argv
    process = subprocess.Popen(
        command,
        stdout=stdout,
        stderr=stderr,
        cwd=cwd,
        start_new_session=os.name == "posix",
    )
    try:
        if sys.platform.startswith("linux"):
            return process.wait()
        return process.wait(timeout=timeout)
    finally:
        if sys.platform.startswith("linux"):
            stop_supervisor(process)
        else:
            cleanup_group(process)
