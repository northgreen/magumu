"""用真实 Cargo target 元数据验证架构门禁及库种类识别。"""

import copy
import importlib.util
import json
import subprocess
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location(
    "workspace_architecture", ROOT / "scripts/check_workspace_architecture.py"
)
ARCHITECTURE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(ARCHITECTURE)


class ArchitectureTests(unittest.TestCase):
    """回归显式 rlib 的 Cargo kind 被门禁误当作缺少业务库的问题。"""

    @classmethod
    def setUpClass(cls):
        """读取清单事实；领域实现边与动态入口检查分别断言。"""
        cls.metadata = json.loads(
            subprocess.check_output(
                [
                    "cargo",
                    "metadata",
                    "--offline",
                    "--locked",
                    "--no-deps",
                    "--format-version=1",
                ],
                cwd=ROOT,
                text=True,
            )
        )

    def entry_errors(self, document):
        """只筛选本组负责的业务库与动态入口诊断。"""
        return [
            error
            for error in ARCHITECTURE.inspect(document)
            if "业务库" in error or "cdylib example" in error
        ]

    def test_actual_explicit_rlib_targets_are_accepted(self):
        self.assertEqual(self.entry_errors(self.metadata), [])

    def test_each_example_requires_cdylib(self):
        for package, example in ARCHITECTURE.MODULE_EXAMPLES.items():
            with self.subTest(package=package):
                document = copy.deepcopy(self.metadata)
                owner = next(
                    item for item in document["packages"] if item["name"] == package
                )
                target = next(
                    item for item in owner["targets"] if item["name"] == example
                )
                target["crate_types"] = ["rlib"]
                self.assertEqual(len(self.entry_errors(document)), 1)

    def test_business_library_rejects_extra_abi_type(self):
        for package in ARCHITECTURE.MODULE_EXAMPLES:
            with self.subTest(package=package):
                document = copy.deepcopy(self.metadata)
                owner = next(
                    item for item in document["packages"] if item["name"] == package
                )
                target = next(
                    item
                    for item in owner["targets"]
                    if item["crate_types"] == ["rlib"] and item["kind"] != ["example"]
                )
                target["crate_types"].append("cdylib")
                self.assertEqual(len(self.entry_errors(document)), 1)


if __name__ == "__main__":
    unittest.main()
