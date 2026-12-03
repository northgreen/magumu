"""真实 PowerShell 的清单与路径合同；使用假 cargo，不冒充 Windows 实机。"""

import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

APP = Path(__file__).resolve().parents[1]
SCRIPT = APP / "package.ps1"
SPECIFICATION = json.loads((APP / "distribution.json").read_text())
PACKAGES = " ".join("-p " + name for name in SPECIFICATION["packages"])
COMMAND = """
$ErrorActionPreference = 'Stop'
function git {
    if (($args -join ' ') -ne 'rev-parse --path-format=absolute --git-common-dir') {
        throw 'unexpected git arguments'
    }
    $global:LASTEXITCODE = 0
    return (Join-Path $env:PACKAGE_TEST_ROOT '.git')
}
function cargo {
    $Command = $args -join ' '
    if ($Command -eq "build --profile $env:MAGUMU_PROFILE $env:PACKAGE_TEST_PACKAGES") {
        $global:LASTEXITCODE = 0
        return
    }
    # PowerShell 函数消费 -- 分隔符；native cargo 接收完整 argv。
    if ($Command -notmatch '^run --profile (dev|release) -p magumu config (schema|docs) ') {
        throw "unexpected cargo arguments: $Command"
    }
    $OutputIndex = [Array]::IndexOf($args, '--out')
    if ($OutputIndex -lt 0 -or $OutputIndex + 1 -ge $args.Count) {
        throw 'configuration export requires an explicit output path'
    }
    $Output = $args[$OutputIndex + 1]
    if ($args -contains 'docs') {
        New-Item -ItemType Directory -Force -Path $Output | Out-Null
        Set-Content -LiteralPath (Join-Path $Output 'configuration.md') -Value 'reference'
    } else {
        New-Item -ItemType Directory -Force -Path (Split-Path $Output) | Out-Null
        Set-Content -LiteralPath $Output -Value '{"description":"test schema"}'
    }
    $global:LASTEXITCODE = 0
}
Set-Location -LiteralPath $env:PACKAGE_TEST_CALLER
& $env:PACKAGE_TEST_SCRIPT -Destination $env:PACKAGE_TEST_DESTINATION
"""
SUFFIX = ".exe" if sys.platform == "win32" else ""
BINARIES = tuple(name + SUFFIX for name in SPECIFICATION["binaries"])


def library_name(name):
    """夹具按当前平台生成文件名，内容明确是假产物。"""
    if sys.platform == "win32":
        return name + ".dll"
    if sys.platform == "darwin":
        return "lib" + name + ".dylib"
    return "lib" + name + ".so"


def prepare_repository(root):
    """复制真实发布规格和资源，二进制仅作为复制路径的文字夹具。"""
    (root / "app").mkdir(parents=True)
    for name in ("package.ps1", "distribution.json", "release_inventory.py"):
        shutil.copyfile(APP / name, root / "app" / name)
    for entry in (
        "agent/src/lib.rs",
        "tui/src/lib.rs",
        "app/src/lib.rs",
        "app/src/main.rs",
        "diagram-worker/src/lib.rs",
        "diagram-worker/src/main.rs",
        "language-lua/src/lib.rs",
        "tool-presenter-module/src/lib.rs",
        "theme-module/src/lib.rs",
        "syntax-engine/src/lib.rs",
        "syntax-module/src/lib.rs",
        "vcs-provider/src/lib.rs",
        "vcs-module/src/lib.rs",
        "document-reader/src/lib.rs",
        "document-formats/src/lib.rs",
        "document-formats-module/src/lib.rs",
    ):
        path = root / entry
        path.parent.mkdir(parents=True, exist_ok=True)
        path.touch()
    for resource in SPECIFICATION["resources"]:
        source = APP.parent / resource["source"]
        destination = root / resource["source"]
        destination.parent.mkdir(parents=True, exist_ok=True)
        if source.is_dir():
            shutil.copytree(source, destination)
        else:
            shutil.copyfile(source, destination)
    for pattern in SPECIFICATION["documents"]:
        for source in APP.parent.glob(pattern):
            destination = root / source.relative_to(APP.parent)
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(source, destination)
    modules = [library_name(module["name"]) for module in SPECIFICATION["modules"]]
    for profile in ("debug", "release"):
        artifact = root / "target" / profile
        artifact.mkdir(parents=True)
        for name in (*BINARIES, *modules):
            (artifact / name).write_text(name, encoding="utf-8")


@unittest.skipUnless(shutil.which("pwsh"), "需要 PowerShell 解析和执行脚本")
class PackagePaths(unittest.TestCase):
    """PowerShell 和发布解析器真实执行，cargo 以有断言的函数替代。"""

    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="magumu package & ")
        self.addCleanup(temporary.cleanup)
        base = Path(temporary.name)
        root = base / "repository space"
        self.caller = base / "caller space"
        self.caller.mkdir()
        prepare_repository(root)
        self.env = {
            **os.environ,
            "PACKAGE_TEST_SCRIPT": str(root / "app/package.ps1"),
            "PACKAGE_TEST_CALLER": str(self.caller),
            "PACKAGE_TEST_ROOT": str(root),
            "PACKAGE_TEST_PACKAGES": PACKAGES,
            "CARGO_TARGET_DIR": "target",
        }

    def test_destination_and_target_with_spaces(self):
        for profile in ("dev", "release"):
            for absolute in (False, True):
                with self.subTest(profile=profile, absolute=absolute):
                    self.check_package(profile, absolute)

    def check_package(self, profile, absolute):
        """核对相对/绝对安装目录，模块清单和真实资源的完整复制。"""
        name = f"install space & [literal] {profile} {absolute}"
        destination = self.caller / name
        self.env["MAGUMU_PROFILE"] = profile
        self.env["PACKAGE_TEST_DESTINATION"] = str(destination) if absolute else name
        result = subprocess.run(
            ["pwsh", "-NoProfile", "-NonInteractive", "-Command", COMMAND],
            env=self.env,
            text=True,
            capture_output=True,
            timeout=30,
            check=False,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        document = json.loads((destination / "release-manifest.json").read_text())
        self.assertEqual(document["format"], 1)
        self.assertEqual(len(document["modules"]), len(SPECIFICATION["modules"]))
        for binary in BINARIES:
            self.assertEqual((destination / binary).read_text(), binary)
        for module in document["modules"]:
            self.assertEqual(
                (destination / module["path"]).read_text(),
                library_name(module["name"]),
            )
        self.assertEqual(
            sorted(path.name for path in (destination / "schema").iterdir()),
            [
                f"{section}.schema.json"
                for section in (
                    "agent",
                    "application",
                    "documents",
                    "keymap",
                    "knowledge",
                    "skills",
                    "startup",
                    "theme",
                )
            ],
        )
        self.assertIn(
            "reference", (destination / "reference/configuration.md").read_text()
        )
        runtime = json.loads((destination / "components/lua-runtime.json").read_text())
        self.assertEqual(
            (destination / "components" / runtime["path"]).resolve(),
            destination / "modules" / library_name("composition_language_lua"),
        )

    def test_no_shell_string_execution(self):
        source = SCRIPT.read_text(encoding="utf-8")
        self.assertNotIn("Invoke-Expression", source)
        self.assertNotIn("cmd /c", source)
        self.assertIn("& cargo build --profile $Profile @PackageArguments", source)
        self.assertIn("app/release_inventory.py", source)
        self.assertIn("-p magumu -- config schema", source)
        self.assertIn("-p magumu -- config docs", source)


if __name__ == "__main__":
    unittest.main()
