"""真实装配子进程忽略旧全局锁与守卫，运行阶段消费独立暂存副本。"""

import json
import os
import secrets
import signal
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

APP = Path(__file__).resolve().parents[1]

WORKER = """import importlib.machinery
import importlib.util
import json
import os
from pathlib import Path
import sys

root = Path(os.environ["ASSEMBLY_TEST_ROOT"])
config = json.loads((root / "fixture.json").read_text())
loader = importlib.machinery.SourceFileLoader("assembly_test", config["script"])
spec = importlib.util.spec_from_loader(loader.name, loader)
dev = importlib.util.module_from_spec(spec)
loader.exec_module(dev)
dev.ROOT = root
dev.__file__ = __file__
dev.subprocess.check_output = lambda *a, **k: str(root / ".git") + "\\n"


def metadata(_root):
    (root / "metadata.checked").write_text(config["version"])
    return config["metadata"]


def build(options, selected, target):
    if options.no_build:
        return
    dev.inventory.validate_metadata(selected, metadata(root))
    (root / "build.checked").write_text(config["version"])


def versions(stage):
    document = dev.inventory.verify(stage)
    return [(stage / "magumu").read_text()] + [
        (stage / module["path"]).read_text()
        for module in document["modules"]
    ]


def run(stage, arguments):
    complete = json.loads((root / "complete.json").read_text())
    assert complete["pid"] != os.getpid(), complete
    assert complete["stage"] == str(stage), complete
    assert arguments == [config["argument"], "space & [literal]"], arguments
    # 替换输入后再次核对暂存清单，确认运行消费独立装配副本。
    for key in ("host_artifact", "module_artifact"):
        Path(config[key]).write_text(config["replacement"])
    actual = versions(stage)
    assert actual == [config["version"]] * 2, actual
    (root / "application.json").write_text(json.dumps({
        "stage": str(stage), "versions": actual, "arguments": arguments,
    }))
    return config["exitcode"]


dev.inventory.cargo_metadata = metadata
dev.build = build
dev.run = run
result = dev.main()
if "--assemble-to" in sys.argv:
    stage = Path(sys.argv[sys.argv.index("--assemble-to") + 1])
    actual = versions(stage)
    assert actual == [config["version"]] * 2, actual
    (root / "complete.json").write_text(json.dumps({
        "stage": str(stage), "versions": actual, "pid": os.getpid(),
    }))
sys.exit(result)
"""

GUARD = """import fcntl
import os
from pathlib import Path

root = Path(os.environ["ASSEMBLY_TEST_ROOT"])
(root / "guard.called").write_text("unexpected guard invocation")
with (root / "shared.lock").open("a+") as stream:
    fcntl.flock(stream, fcntl.LOCK_EX)
raise AssertionError("obsolete guard executed")
"""


def fixture(root):
    """身份、版本和profile采用运行期随机值，产物仅驻临时根。"""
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
                "role": "assembly",
                "interface": {
                    "namespace": "test",
                    "name": "assembly",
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
        "script": str(APP.parents[1] / "scripts/dev-run"),
        "metadata": metadata,
        "profile": profile,
        "version": secrets.token_hex(32),
        "replacement": secrets.token_hex(32),
        "argument": secrets.token_hex(12),
        "module_artifact": str(module_artifact),
        "host_artifact": str(host_artifact),
    }
    (root / "packages/app").mkdir(parents=True)
    (root / "packages/app/distribution.json").write_text(
        json.dumps(specification)
    )
    module_artifact.parent.mkdir(parents=True)
    host_artifact.write_text(config["version"])
    module_artifact.write_text(config["version"])
    (root / "worker.py").write_text(WORKER)
    (root / "guard.py").write_text(GUARD)
    return config


@unittest.skipUnless(os.name == "posix", "旧flock持有回归需要POSIX")
class DevelopmentAssembly(unittest.TestCase):
    """父进程持续持有旧锁，装配、传参和退出清理仍须完成。"""

    def test_legacy_lock_and_guards_are_ignored(self):
        self.exercise_modes(0)

    def test_application_failure_preserves_status_and_cleans_stage(self):
        self.exercise_modes(secrets.randbelow(124) + 1)

    def exercise_modes(self, exitcode):
        for no_build in (False, True):
            for guard in (None, "guard.py", "missing-guard.py"):
                with self.subTest(no_build=no_build, guard=guard):
                    self.exercise(no_build, guard, exitcode)

    def exercise(self, no_build, guard, exitcode):
        import fcntl

        with tempfile.TemporaryDirectory(prefix="magumu assembly & ") as raw:
            root = Path(raw)
            config = {**fixture(root), "exitcode": exitcode}
            (root / "fixture.json").write_text(json.dumps(config))
            environment = {
                **os.environ,
                "ASSEMBLY_TEST_ROOT": str(root),
                "MAGUMU_BUILD_LOCK": str(root / "shared.lock"),
                "CARGO_TARGET_DIR": str(root / "target"),
                "PYTHONDONTWRITEBYTECODE": "1",
            }
            environment.pop("MAGUMU_BUILD_GUARD", None)
            if guard is not None:
                environment["MAGUMU_BUILD_GUARD"] = str(root / guard)
            command = [
                sys.executable,
                str(root / "worker.py"),
                "--all",
                "--profile",
                config["profile"],
            ]
            if no_build:
                command.append("--no-build")
            command += ["--", config["argument"], "space & [literal]"]
            with (root / "shared.lock").open("a+") as lock:
                fcntl.flock(lock, fcntl.LOCK_EX)
                self.launch(root, environment, command, exitcode)
                self.check_result(root, config, no_build)

    def launch(self, root, environment, command, exitcode):
        """超时回收整个装配进程组，并保留两路输出帮助定位回归。"""
        process = subprocess.Popen(
            command,
            cwd=root,
            env=environment,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            start_new_session=True,
        )
        try:
            output, error = process.communicate(timeout=15)
        except subprocess.TimeoutExpired:
            os.killpg(process.pid, signal.SIGKILL)
            output, error = process.communicate(timeout=5)
            self.fail(f"旧锁阻塞装配\nstdout: {output}\nstderr: {error}")
        finally:
            # 断言失败时同样回收装配子进程及意外启动的旧守卫。
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            process.wait(timeout=5)
        self.assertEqual(process.returncode, exitcode, (output, error))

    def check_result(self, root, config, no_build):
        """装配阶段与运行阶段分别校验清单，并核对退出后的目录回收。"""
        self.assertEqual(
            (root / "metadata.checked").read_text(), config["version"]
        )
        self.assertEqual((root / "build.checked").exists(), not no_build)
        self.assertFalse((root / "guard.called").exists())
        complete = json.loads((root / "complete.json").read_text())
        runtime = json.loads((root / "application.json").read_text())
        for result in (complete, runtime):
            self.assertEqual(result["versions"], [config["version"]] * 2)
        self.assertEqual(
            runtime["arguments"], [config["argument"], "space & [literal]"]
        )
        self.assertFalse(Path(runtime["stage"]).exists())
        for key in ("host_artifact", "module_artifact"):
            self.assertEqual(
                Path(config[key]).read_text(), config["replacement"]
            )


if __name__ == "__main__":
    unittest.main()
