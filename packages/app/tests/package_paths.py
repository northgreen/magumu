"""真实Unix/PowerShell入口，生成式临时仓库和假Cargo验证路径与命令。"""

import json
import os
import random
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

APP = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(APP))
from distribution_build import (
    artifact_path,
    load_specification,
    profile_directory,
    unified_command,
)
from release_inventory import verify

SPECIFICATION = load_specification(APP.parents[1])
FAKE_CARGO = """#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
args = sys.argv[1:]
root = Path(os.environ["PACKAGE_TEST_ROOT"])
if args == ["metadata", "--format-version", "1"]:
    print((root / "metadata.json").read_text())
elif args[:1] == ["build"]:
    with (root / "commands.jsonl").open("a") as stream:
        stream.write(json.dumps(["cargo", *args]) + "\\n")
else:
    sys.exit("unexpected cargo arguments: " + repr(args))
"""
FAKE_APPLICATION = """#!/usr/bin/env python3
import json, sys
from pathlib import Path
args = sys.argv[1:]
assert args[:2] in (["config", "schema"], ["config", "docs"]), args
output = Path(args[args.index("--out") + 1])
if args[1] == "docs":
    output.mkdir(parents=True)
    (output / "configuration.md").write_text("reference")
else:
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(json.dumps({"description": "generated schema"}))
"""


def executable(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")
    path.chmod(0o700)


def prepare_repository(root, profiles):
    """源码根、Cargo metadata及examples产物均由真实规格派生。"""
    (root / "packages/app").mkdir(parents=True)
    for name in (
        "package.ps1",
        "package.sh",
        "distribution.json",
        "release_inventory.py",
        "distribution_build.py",
        "distribution_freshness.py",
        "distribution_contract.py",
    ):
        shutil.copyfile(APP / name, root / "packages/app" / name)
    for resource in SPECIFICATION["resources"]:
        source = APP.parents[1] / resource["source"]
        destination = root / resource["source"]
        destination.parent.mkdir(parents=True, exist_ok=True)
        if source.is_dir():
            shutil.copytree(source, destination)
        else:
            shutil.copyfile(source, destination)
    for pattern in SPECIFICATION["documents"]:
        for source in APP.parents[1].glob(pattern):
            destination = root / source.relative_to(APP.parents[1])
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(source, destination)
    packages = {}
    for target in SPECIFICATION["build_targets"]:
        path = root / "packages" / target["package"] / (target["name"] + ".rs")
        path.parent.mkdir(parents=True, exist_ok=True)
        path.touch()
        packages.setdefault(target["package"], []).append(
            {
                "name": target["name"],
                "kind": [
                    "cdylib" if target["kind"] == "lib" else target["kind"]
                ],
                "crate_types": ["bin" if target["kind"] == "bin" else "cdylib"],
                "src_path": str(path),
            }
        )
    (root / "metadata.json").write_text(
        json.dumps(
            {
                "packages": [
                    {
                        "name": name,
                        "manifest_path": str(
                            root / "packages" / name / "Cargo.toml"
                        ),
                        "targets": targets,
                    }
                    for name, targets in packages.items()
                ],
            }
        )
    )
    for profile in profiles:
        artifacts = root / "target" / profile_directory(profile)
        for target in SPECIFICATION["build_targets"]:
            path = artifact_path(
                SPECIFICATION, artifacts, target["name"], (target["kind"],)
            )
            path.parent.mkdir(parents=True, exist_ok=True)
            if target["name"] == "magumu":
                executable(path, FAKE_APPLICATION)
            else:
                path.write_text(target["name"])
    executable(root / "fake-bin/cargo", FAKE_CARGO)
    executable(
        root / "fake-bin/git",
        """#!/usr/bin/env python3
import os
from pathlib import Path
print(Path(os.environ["PACKAGE_TEST_ROOT"]) / ".git")
""",
    )
    executable(
        root / "fake-bin/df",
        "#!/bin/sh\nprintf 'Filesystem 1024-blocks Used Available Capacity Mounted\\nfixture 30000000 1 29999999 1%% /\\n'\n",
    )


@unittest.skipIf(os.name == "nt", "假原生产物执行依赖POSIX shebang")
class PackagePaths(unittest.TestCase):
    """入口实际运行；仅Cargo和Schema宿主使用受控替身。"""

    def test_unix_generated_paths(self):
        self.exercise("unix")

    @unittest.skipUnless(shutil.which("pwsh"), "需要PowerShell真实执行器")
    def test_powershell_generated_paths(self):
        self.exercise("powershell")

    def exercise(self, platform):
        rng = random.Random(20261203)
        custom = "profile-" + str(rng.getrandbits(32))
        profiles = ("dev", "release", custom)
        with tempfile.TemporaryDirectory(prefix="magumu package & ") as raw:
            base = Path(raw)
            root = base / ("repository & [" + str(rng.getrandbits(32)) + "]")
            caller = base / "caller space"
            caller.mkdir()
            prepare_repository(root, profiles)
            environment = {
                **os.environ,
                "PATH": str(root / "fake-bin")
                + os.pathsep
                + os.environ["PATH"],
                "PACKAGE_TEST_ROOT": str(root),
                "CARGO_TARGET_DIR": "target",
                "PYTHONDONTWRITEBYTECODE": "1",
            }
            for profile in profiles:
                for absolute in (False, True):
                    with self.subTest(
                        platform=platform, profile=profile, absolute=absolute
                    ):
                        self.check_package(
                            root,
                            caller,
                            environment,
                            platform,
                            profile,
                            absolute,
                        )

    def check_package(
        self, root, caller, environment, platform, profile, absolute
    ):
        name = f"install space & [literal] {profile} {absolute}"
        destination = caller / name
        environment["MAGUMU_PROFILE"] = profile
        argument = str(destination) if absolute else name
        if platform == "unix":
            command = ["sh", str(root / "packages/app/package.sh"), argument]
        else:
            command = [
                "pwsh",
                "-NoProfile",
                "-NonInteractive",
                "-File",
                str(root / "packages/app/package.ps1"),
                "-Destination",
                argument,
            ]
        log = root / "commands.jsonl"
        log.unlink(missing_ok=True)
        result = subprocess.run(
            command,
            check=False,
            cwd=caller,
            env=environment,
            text=True,
            capture_output=True,
            timeout=45,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        actual = [json.loads(line) for line in log.read_text().splitlines()]
        metadata = json.loads((root / "metadata.json").read_text())
        self.assertEqual(
            actual, [unified_command(SPECIFICATION, profile, metadata)]
        )
        document = verify(destination)
        self.assertEqual(document["format"], 1)
        self.assertEqual(
            len(document["modules"]), len(SPECIFICATION["modules"])
        )
        for module in document["modules"]:
            self.assertEqual(set(module), {"name", "role", "interface", "path"})
            self.assertEqual(
                (destination / module["path"]).read_text(), module["name"]
            )
        self.assertEqual(
            sorted(p.name for p in (destination / "schema").iterdir()),
            sorted(
                section + ".schema.json"
                for section in (
                    "application",
                    "agent",
                    "theme",
                    "knowledge",
                    "keymap",
                    "startup",
                    "skills",
                    "documents",
                )
            ),
        )
        self.assertTrue((destination / "reference/configuration.md").is_file())
        manifest = json.loads(
            (destination / "components/lua-runtime.json").read_text()
        )
        module = next(m for m in document["modules"] if m["role"] == "language")
        self.assertEqual(
            (destination / "components" / manifest["path"]).resolve(),
            destination / module["path"],
        )
        # 已有目标须拒绝覆盖；原清单与文件集合保持完整。
        again = subprocess.run(
            command,
            check=False,
            cwd=caller,
            env=environment,
            text=True,
            capture_output=True,
            timeout=45,
        )
        self.assertNotEqual(again.returncode, 0)
        self.assertIn("发布目录已存在", again.stderr)
        self.assertEqual(verify(destination), document)


if __name__ == "__main__":
    unittest.main()
