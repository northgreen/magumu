"""双产物脚本的路径合同；只运行假cargo，不构建或执行Windows程序。"""

import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / "package.ps1"
# 假cargo仍检查完整参数；Mutex、复制和路径解析由真实PowerShell执行。
COMMAND = """
$ErrorActionPreference = 'Stop'
function cargo {
    $Command = $args -join ' '
    if ($Command -match
        '^build --profile (dev|release) -p next-agents -p next_diagram_worker --bins$') {
        $global:LASTEXITCODE = 0
        return
    }
    # PowerShell函数把--当成解析分隔符，不把它留在$args；真实native cargo仍接收它。
    if ($Command -notmatch '^run --profile (dev|release) -p next-agents config (schema|docs) ') {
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
BINARIES = ("next-agents.exe", "next-diagram-worker.exe")


def prepare_repository(root):
    """创建含空格与元字符的假仓库和双产物，不运行真实cargo。"""
    (root / "app").mkdir(parents=True)
    shutil.copyfile(SCRIPT, root / "app/package.ps1")
    for entry in (
        "agent/src/lib.rs",
        "tui/src/lib.rs",
        "app/src/lib.rs",
        "app/src/main.rs",
        "diagram-worker/src/lib.rs",
        "diagram-worker/src/main.rs",
    ):
        path = root / entry
        path.parent.mkdir(parents=True, exist_ok=True)
        path.touch()
    (root / "app/config.example.json").write_text(
        '{"version":2}',
        encoding="utf-8",
    )
    for profile in ("debug", "release"):
        artifact = root / "output space & literal" / profile
        artifact.mkdir(parents=True)
        for name in BINARIES:
            (artifact / name).write_text(name, encoding="utf-8")


@unittest.skipUnless(shutil.which("pwsh"), "需要PowerShell解析和执行脚本")
class PackagePaths(unittest.TestCase):
    """真实PowerShell执行打包脚本，所有文件由addCleanup回收。"""

    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="next package & ")
        self.addCleanup(temporary.cleanup)
        base = Path(temporary.name)
        root = base / "repository space"
        self.caller = base / "caller space"
        self.caller.mkdir()
        prepare_repository(root)
        self.env = os.environ.copy()
        self.env["PACKAGE_TEST_SCRIPT"] = str(root / "app/package.ps1")
        self.env["PACKAGE_TEST_CALLER"] = str(self.caller)
        self.env["CARGO_TARGET_DIR"] = "output space & literal"

    def test_destination_and_target_with_spaces(self):
        # 调用目录与仓库分离，检测Push-Location改变相对安装路径的问题。
        for profile in ("dev", "release"):
            for absolute in (False, True):
                with self.subTest(profile=profile, absolute=absolute):
                    self.check_install(profile, absolute)

    def check_install(self, profile, absolute):
        """核对相对/绝对安装目录与相对target，并逐字比较复制产物。"""
        name = f"install space & [literal] {profile} {absolute}"
        destination = self.caller / name
        self.env["NEXT_AGENTS_PROFILE"] = profile
        self.env["PACKAGE_TEST_DESTINATION"] = (
            str(destination) if absolute else name
        )
        result = subprocess.run(
            ["pwsh", "-NoProfile", "-NonInteractive", "-Command", COMMAND],
            env=self.env,
            text=True,
            capture_output=True,
            timeout=30,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(destination.is_dir(), result.stdout)
        self.assertEqual(
            sorted(p.name for p in destination.iterdir()),
            sorted(["config.example.json", "schema", "reference", *BINARIES]),
        )
        self.assertEqual(
            json.loads((destination / "config.example.json").read_text()),
            {"version": 2},
        )
        for binary in BINARIES:
            self.assertEqual((destination / binary).read_text(), binary)
        self.assertEqual(
            sorted(path.name for path in (destination / "schema").iterdir()),
            [f"{section}.schema.json" for section in
             ["agent", "application", "keymap", "knowledge", "startup", "theme"]],
        )
        self.assertIn("reference", (destination / "reference/configuration.md").read_text())

    def test_no_shell_string_execution(self):
        # 静态合同：参数原样传递，禁止拼接shell命令字符串。
        source = SCRIPT.read_text(encoding="utf-8")
        self.assertNotIn("Invoke-Expression", source)
        self.assertNotIn("cmd /c", source)
        self.assertIn("& cargo build --profile $Profile", source)
        self.assertIn("'next-agents.exe', 'next-diagram-worker.exe'", source)
        self.assertIn("Copy-Item -LiteralPath", source)
        self.assertIn("-p next-agents -- config schema", source)
        self.assertIn("-p next-agents -- config docs", source)


if __name__ == "__main__":
    unittest.main()
