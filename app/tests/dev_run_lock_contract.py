"""真实进程争锁：复制暂停期间保持共享锁，运行阶段仅消费独立副本。"""

import json
import os
import secrets
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

APP = Path(__file__).resolve().parents[1]

WORKER = """import fcntl
import importlib.machinery
import importlib.util
import json
import os
from pathlib import Path
import socket
import sys

root = Path(os.environ["LOCK_TEST_ROOT"])
config = json.loads((root / "fixture.json").read_text())
loader = importlib.machinery.SourceFileLoader("lock_test_dev", config["script"])
spec = importlib.util.spec_from_loader(loader.name, loader)
dev = importlib.util.module_from_spec(spec)
loader.exec_module(dev)
dev.ROOT = root
dev.__file__ = __file__
dev.subprocess.check_output = lambda *a, **k: str(root / ".git") + "\\n"


def assert_locked():
    with (root / "shared.lock").open("a+") as stream:
        try:
            fcntl.flock(stream, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            return
        raise AssertionError("shared lock must cover this operation")


def metadata(_root):
    assert_locked()
    (root / "metadata.checked").write_text(config["version"])
    return config["metadata"]


def build(options, selected, target):
    if options.no_build:
        return
    metadata(root)
    (root / "build.checked").write_text(config["version"])


def run(stage, arguments):
    # 独立取得锁证明装配守卫已退出；竞争顺序由调度决定。
    with (root / "shared.lock").open("a+") as stream:
        fcntl.flock(stream, fcntl.LOCK_EX)
        document = dev.inventory.verify(stage)
        versions = [(stage / "magumu").read_text()]
        versions += [(stage / m["path"]).read_text() for m in document["modules"]]
        assert versions == [config["version"]] * 2, versions
        assert arguments == [config["argument"]], arguments
        (root / "application.json").write_text(json.dumps({
            "stage": str(stage), "versions": versions,
        }))
    return 0


dev.inventory.cargo_metadata = metadata
dev.build = build
dev.run = run
original_copy = dev.inventory.copy_resource
channel = None
if "--assemble-to" in sys.argv:
    channel = socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM)
    channel.settimeout(15)
    channel.bind(str(root / "worker.sock"))


def copy(source, destination):
    if channel is not None and source == Path(config["module_artifact"]):
        assert_locked()
        channel.sendto(b"paused", str(root / "controller.sock"))
        assert channel.recv(64) == b"resume"
        assert_locked()
    original_copy(source, destination)


dev.inventory.copy_resource = copy
result = dev.main()
if channel is not None:
    stage = Path(sys.argv[sys.argv.index("--assemble-to") + 1])
    assert_locked()
    document = dev.inventory.verify(stage)
    versions = [(stage / "magumu").read_text()]
    versions += [(stage / m["path"]).read_text() for m in document["modules"]]
    assert versions == [config["version"]] * 2, versions
    (root / "complete.json").write_text(json.dumps({
        "stage": str(stage), "versions": versions,
    }))
    assert_locked()
    channel.sendto(b"assembled", str(root / "controller.sock"))
    channel.close()
sys.exit(result)
"""

COMPETITOR = """import fcntl
import json
import os
from pathlib import Path
import socket

root = Path(os.environ["LOCK_TEST_ROOT"])
config = json.loads((root / "fixture.json").read_text())
channel = socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM)
address = str(root / "controller.sock")
with (root / "shared.lock").open("a+") as stream:
    channel.sendto(b"attempting", address)
    try:
        fcntl.flock(stream, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        channel.sendto(b"blocked", address)
        fcntl.flock(stream, fcntl.LOCK_EX)
    else:
        channel.sendto(b"early-acquisition", address)
        raise AssertionError("copy was exposed to concurrent replacement")
    complete = json.loads((root / "complete.json").read_text())
    assert complete["versions"] == [config["version"]] * 2, complete
    for path in (Path(config["host_artifact"]), Path(config["module_artifact"])):
        path.write_text(config["replacement"])
    channel.sendto(b"acquired", address)
"""

GUARD = """import fcntl
import json
import os
from pathlib import Path
import sys

root = Path(os.environ["LOCK_TEST_ROOT"])
with (root / "guard.json").open("x") as output:
    json.dump(sys.argv[1:], output)
fd = os.open(root / "shared.lock", os.O_CREAT | os.O_RDWR, 0o600)
fcntl.flock(fd, fcntl.LOCK_EX)
os.set_inheritable(fd, True)
os.execvp(sys.argv[1], sys.argv[1:])
"""


def terminate(process, group=False):
    if process is None:
        return {"status": "not started"}
    if group:
        try:
            os.killpg(process.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
    elif process.poll() is None:
        process.kill()
    output, error = process.communicate(timeout=10)
    return {
        "exitcode": process.returncode,
        "stdout": output.decode("utf-8", errors="replace"),
        "stderr": error.decode("utf-8", errors="replace"),
    }


def fixture(root):
    """所有身份、版本和profile使用运行期随机值，产物仅驻临时根。"""
    sys.path.insert(0, str(APP))
    from distribution_contract import library_name

    token = secrets.token_hex(12)
    module = "module_" + token
    profile = "profile-" + token
    host_artifact = root / "target" / profile / "magumu"
    module_artifact = host_artifact.parent / "examples" / library_name(module)
    specification = {
        "format": 2,
        "build_targets": [
            {"package": "host_" + token, "kind": "bin", "name": "magumu"},
            {"package": "module_" + token, "kind": "example", "name": module},
        ],
        "binaries": ["magumu"],
        "modules": [
            {
                "name": module,
                "role": "race",
                "interface": {
                    "namespace": "test",
                    "name": "race",
                    "major": 1,
                },
            }
        ],
        "resources": [],
        "module_manifests": [],
        "documents": [],
        "generated": [],
    }
    metadata = {
        "packages": [
            {
                "name": target["package"],
                "targets": [
                    {
                        "name": target["name"],
                        "kind": [target["kind"]],
                        "crate_types": [
                            "bin" if target["kind"] == "bin" else "cdylib"
                        ],
                        "src_path": str(root / (target["name"] + ".rs")),
                    }
                ],
            }
            for target in specification["build_targets"]
        ]
    }
    config = {
        "script": str(APP.parent / "scripts/dev-run"),
        "metadata": metadata,
        "profile": profile,
        "version": secrets.token_hex(32),
        "replacement": secrets.token_hex(32),
        "argument": secrets.token_hex(12),
        "module_artifact": str(module_artifact),
        "host_artifact": str(host_artifact),
        "module_filename": library_name(module),
    }
    (root / "app").mkdir()
    shutil.copyfile(APP / "build_lock.py", root / "app/build_lock.py")
    (root / "app/distribution.json").write_text(json.dumps(specification))
    (root / "fixture.json").write_text(json.dumps(config))
    module_artifact.parent.mkdir(parents=True)
    host_artifact.write_text(config["version"])
    module_artifact.write_text(config["version"])
    for name, content in (
        ("worker.py", WORKER),
        ("competitor.py", COMPETITOR),
        ("guard.py", GUARD),
    ):
        (root / name).write_text(content)
    return config


@unittest.skipUnless(
    hasattr(socket, "AF_UNIX") and os.name == "posix",
    "共享flock争用回归需要POSIX本地套接字",
)
class DevelopmentLock(unittest.TestCase):
    def test_failure_reports_both_process_streams(self):
        token = secrets.token_hex(16)
        program = """import os
from pathlib import Path
import socket

root = Path(os.environ["LOCK_TEST_ROOT"])
channel = socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM)
address = str(root / "controller.sock")
channel.sendto(b"attempting", address)
os.write(1, TOKEN + b" stdout\\n")
os.write(2, TOKEN + b" stderr\\n")
channel.sendto(b"injected-failure", address)
""".replace("TOKEN", repr(token.encode()))
        with (
            patch(__name__ + ".COMPETITOR", program),
            self.assertRaises(AssertionError) as caught,
        ):
            self.exercise(no_build=False, custom_guard=False)
        message = str(caught.exception)
        self.assertIn(token + " stdout", message)
        self.assertIn(token + " stderr", message)
        self.assertIn('"launcher"', message)
        self.assertIn('"competitor"', message)
        self.assertIn('"exitcode"', message)

    def test_lock_covers_build_and_copy_with_default_guard(self):
        for no_build in (False, True):
            with self.subTest(no_build=no_build):
                self.exercise(no_build, custom_guard=False)

    def test_custom_guard_wraps_entire_assembly_once(self):
        for no_build in (False, True):
            with self.subTest(no_build=no_build):
                self.exercise(no_build, custom_guard=True)

    def exercise(self, no_build, custom_guard):
        with tempfile.TemporaryDirectory(prefix="magumu race & ") as raw:
            root = Path(raw)
            config = fixture(root)
            environment = {
                **os.environ,
                "LOCK_TEST_ROOT": str(root),
                "MAGUMU_BUILD_LOCK": str(root / "shared.lock"),
                "CARGO_TARGET_DIR": str(root / "target"),
                "PYTHONDONTWRITEBYTECODE": "1",
            }
            environment.pop("MAGUMU_BUILD_GUARD", None)
            if custom_guard:
                environment["MAGUMU_BUILD_GUARD"] = str(root / "guard.py")
            command = [
                sys.executable,
                str(root / "worker.py"),
                "--all",
                "--profile",
                config["profile"],
            ]
            if no_build:
                command.append("--no-build")
            command += ["--", config["argument"]]
            self.contend(root, config, environment, command)
            self.assertEqual(
                (root / "metadata.checked").read_text(), config["version"]
            )
            self.assertEqual((root / "build.checked").exists(), not no_build)
            complete = json.loads((root / "complete.json").read_text())
            self.assertEqual(complete["versions"], [config["version"]] * 2)
            if custom_guard:
                wrapped = json.loads((root / "guard.json").read_text())
                self.assertEqual(
                    wrapped[:2], [sys.executable, str(root / "worker.py")]
                )
                self.assertIn("--assemble-to", wrapped)
            runtime = json.loads((root / "application.json").read_text())
            self.assertEqual(runtime["versions"], [config["version"]] * 2)
            self.assertFalse(Path(runtime["stage"]).exists())
            self.assertEqual(
                Path(config["host_artifact"]).read_text(), config["replacement"]
            )
            self.assertEqual(
                Path(config["module_artifact"]).read_text(),
                config["replacement"],
            )

    def contend(self, root, config, environment, command):
        competitor = None
        with socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM) as channel:
            channel.bind(str(root / "controller.sock"))
            channel.settimeout(15)
            launcher = subprocess.Popen(
                command,
                cwd=root,
                env=environment,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                start_new_session=True,
            )
            try:
                message, worker = channel.recvfrom(128)
                self.assertEqual(message, b"paused")
                competitor = subprocess.Popen(
                    [sys.executable, str(root / "competitor.py")],
                    cwd=root,
                    env=environment,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE,
                )
                self.assertEqual(channel.recv(128), b"attempting")
                self.assertEqual(channel.recv(128), b"blocked")
                channel.sendto(b"resume", worker)
                completed = {channel.recv(128), channel.recv(128)}
                self.assertEqual(completed, {b"assembled", b"acquired"})
                for process in (competitor, launcher):
                    output, error = process.communicate(timeout=15)
                    self.assertEqual(process.returncode, 0, (output, error))
            except Exception as error:
                diagnostics = {
                    "competitor": terminate(competitor),
                    "launcher": terminate(launcher, group=True),
                }
                competitor = launcher = None
                raise AssertionError(
                    f"{type(error).__name__}: {error}\n"
                    + json.dumps(diagnostics, ensure_ascii=False, indent=2)
                ) from error
            finally:
                terminate(competitor)
                terminate(launcher, group=True)
