"""用真实 Cargo target 元数据验证架构门禁及库种类识别。"""

import copy
import importlib.util
import json
import random
import subprocess
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location(
    "workspace_architecture", ROOT / "scripts/check_workspace_architecture.py"
)
ARCHITECTURE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(ARCHITECTURE)


def generated_metadata():
    """完整包表加最小合法入口，随机依赖图从独立干净状态开始。"""
    packages = []
    for name in sorted(ARCHITECTURE.EXPECTED):
        targets = []
        if name in ARCHITECTURE.MODULE_EXAMPLES:
            targets = [
                {"name": name, "kind": ["rlib"], "crate_types": ["rlib"]},
                {"name": ARCHITECTURE.MODULE_EXAMPLES[name],
                 "kind": ["example"], "crate_types": ["cdylib"]},
            ]
        packages.append(
            {"id": name, "name": name, "dependencies": [], "targets": targets}
        )
    return {"workspace_members": [item["id"] for item in packages],
            "packages": packages}


def add_dependency(document, source, dependency_name, kind=None, **attributes):
    owner = next(item for item in document["packages"] if item["name"] == source)
    owner["dependencies"].append(
        {"name": dependency_name, "kind": kind, **attributes}
    )


class ProductionGraphTests(unittest.TestCase):
    def test_generated_clean_workspace_is_accepted(self):
        self.assertEqual(len(ARCHITECTURE.EXPECTED), 36)
        self.assertEqual(ARCHITECTURE.inspect(generated_metadata()), [])

    def test_generated_transitive_runtime_paths_are_rejected(self):
        rng = random.Random(20261207)
        for source in sorted(ARCHITECTURE.RUNTIME_INDEPENDENT):
            intermediates = sorted(
                ARCHITECTURE.EXPECTED - {source, "magumu_run_controller"}
            )
            for case in range(20):
                document = generated_metadata()
                chain = [source, *rng.sample(intermediates, rng.randint(1, 8)),
                         "magumu_run_controller"]
                for left, right in zip(chain, chain[1:]):
                    add_dependency(document, left, right)
                with self.subTest(source=source, case=case):
                    self.assertIn(
                        "禁止的运行实现生产路径：" + " -> ".join(chain),
                        ARCHITECTURE.inspect(document),
                    )

    def test_each_consumer_rejects_direct_runtime_dependency(self):
        for source in sorted(ARCHITECTURE.RUNTIME_INDEPENDENT):
            document = generated_metadata()
            add_dependency(document, source, "magumu_run_controller")
            with self.subTest(source=source):
                self.assertIn(
                    f"禁止的运行实现生产路径：{source} -> magumu_run_controller",
                    ARCHITECTURE.inspect(document),
                )

    def test_development_edges_break_generated_runtime_paths(self):
        rng = random.Random(20261208)
        for source in sorted(ARCHITECTURE.RUNTIME_INDEPENDENT):
            for kind in (None, "build"):
                chain = [source, "magumu_i18n", "magumu_run_controller"]
                development_edge = rng.randrange(len(chain) - 1)
                document = generated_metadata()
                for index, (left, right) in enumerate(zip(chain, chain[1:])):
                    add_dependency(document, left, right,
                                   "dev" if index == development_edge else kind)
                with self.subTest(source=source, kind=kind):
                    errors = ARCHITECTURE.inspect(document)
                    self.assertFalse(any("生产路径" in error for error in errors))

    def test_optional_platform_build_and_renamed_edges_are_checked(self):
        for kind in (None, "build"):
            document = generated_metadata()
            add_dependency(document, "magumu_theme_module", "magumu_i18n",
                           kind, optional=True, target="cfg(windows)",
                           rename="display_support")
            add_dependency(document, "magumu_i18n", "magumu_run_controller")
            self.assertIn(
                "禁止的运行实现生产路径：magumu_theme_module -> "
                "magumu_i18n -> magumu_run_controller",
                ARCHITECTURE.inspect(document),
            )

    def test_cycles_terminate_and_shortest_path_is_reported(self):
        graph = {"view": {"a", "runtime"}, "a": {"view", "runtime"}}
        self.assertEqual(ARCHITECTURE.dependency_path(graph, "view", "runtime"),
                         ("view", "runtime"))
        self.assertEqual(ARCHITECTURE.dependency_path(graph, "view", "absent"), ())

    def test_local_allowlists_reject_every_unlisted_workspace_package(self):
        for source, allowed in ARCHITECTURE.ALLOWED_LOCAL.items():
            for target in sorted(ARCHITECTURE.EXPECTED - allowed - {source}):
                document = generated_metadata()
                add_dependency(document, source, target)
                with self.subTest(source=source, target=target):
                    self.assertIn(f"禁止的领域依赖：{source} -> {target}",
                                  ARCHITECTURE.inspect(document))

    def test_kernel_and_runtime_implementation_guards_remain_strict(self):
        for source, dependencies in (
            ("magumu_agent", {"reqwest", "image", "base64", "httpdate"}),
            ("magumu_run_controller", ARCHITECTURE.RUN_CONTROLLER_IMPLEMENTATIONS),
        ):
            for target in sorted(dependencies):
                document = generated_metadata()
                add_dependency(document, source, target)
                self.assertTrue(any(f"{source} -> {target}" in error
                                    for error in ARCHITECTURE.inspect(document)))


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
