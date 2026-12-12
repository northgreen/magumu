"""Small-scale suite contract, failure and independent execution tests."""

import json
import random
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

from performance_baseline.storage import Failure, atomic_json
from performance_suite.building import cargo_executable, compile_target
from performance_suite.cli import parser
from performance_suite.contracts import (
    SUITE_REVISION,
    coverage,
    digest,
    load_manifest,
    python_identity,
    registry,
)
from performance_suite.execution import run
from performance_suite.measurement import (
    collect,
    collector_argv,
    compare_suite,
    verified_collection,
)


class SuiteTest(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)

    def manifest(self, count=3):
        scenes = [
            {
                "id": f"scene-{index}",
                "binary": "app",
                "argv": ["{python}", "producer.py", "--samples", "{samples}"],
            }
            for index in range(count)
        ]
        artifacts = {}
        for name in ("app", "meter"):
            file = self.root / name
            file.write_text(name)
            artifacts[name] = {"path": name, "sha256": digest(file)}
        file = self.root / "registry.json"
        atomic_json(file, {"schema_version": 1, "scenes": scenes})
        artifacts["registry"] = {"path": file.name, "sha256": digest(file)}
        document = {
            "suite_revision": SUITE_REVISION,
            "python": python_identity(),
            "artifacts": artifacts,
            "build_profile": "dev",
            "scenes": scenes,
            "required_scenes": [scene["id"] for scene in scenes],
        }
        path = self.root / "manifest.json"
        atomic_json(path, document)
        return path, document

    def options(self, manifest, **kwargs):
        defaults = {
            "manifest": str(manifest),
            "scene": None,
            "rounds": 3,
            "samples": 100,
            "profile": "stable",
            "threads": 2,
            "meter_pin": "physical",
            "retries": 2,
            "meter_timeout": 180,
            "scenario_timeout": 1800,
            "round_timeout": 7200,
            "meter": str(self.root / "meter"),
            "output": str(self.root / "collected"),
        }
        return SimpleNamespace(**(defaults | kwargs))

    def test_random_required_scene_removal_fails(self):
        generator = random.Random(20261212)
        for _ in range(25):
            path, document = self.manifest(generator.randint(2, 12))
            document["required_scenes"].pop(
                generator.randrange(len(document["required_scenes"]))
            )
            atomic_json(path, document)
            with self.assertRaisesRegex(Failure, "coverage"):
                load_manifest(path)

    def test_registry_scene_removal_fails(self):
        path, document = self.manifest()
        document["scenes"].pop()
        document["required_scenes"].pop()
        atomic_json(path, document)
        with self.assertRaisesRegex(Failure, "coverage"):
            load_manifest(path)

    def test_sha_change_and_path_escape_fail(self):
        path, document = self.manifest()
        (self.root / "app").write_text("changed")
        with self.assertRaisesRegex(Failure, "SHA-256"):
            load_manifest(path)
        document["artifacts"]["app"]["path"] = "../outside"
        atomic_json(path, document)
        with self.assertRaisesRegex(Failure, "escapes"):
            load_manifest(path)

    def test_registry_rejects_result_reuse(self):
        self.manifest()
        document = json.loads((self.root / "registry.json").read_text())
        document["scenes"][0]["argv"].append("--scenario-result")
        atomic_json(self.root / "registry.json", document)
        with self.assertRaisesRegex(Failure, "execute a producer"):
            registry(self.root / "registry.json")

    def test_cargo_selection_uses_artifact_json(self):
        row = {
            "reason": "compiler-artifact",
            "executable": str(self.root / "probe"),
            "target": {"name": "probe", "kind": ["test"]},
        }
        (self.root / "probe").write_text("binary")
        text = "building...\n" + json.dumps(row)
        self.assertEqual(cargo_executable(text, "probe", "test"),
                         self.root / "probe")
        with self.assertRaisesRegex(Failure, "expected one"):
            cargo_executable(text, "missing", "test")

    def test_cargo_lib_harness_uses_test_profile(self):
        file = self.root / "lib-harness"
        file.write_text("binary")
        row = {"reason": "compiler-artifact", "executable": str(file),
               "profile": {"test": True},
               "target": {"name": "controller", "kind": ["lib"]}}
        self.assertEqual(cargo_executable(json.dumps(row), "controller", "lib"),
                         file)

    def test_cpu_single_defaults_and_forwarding(self):
        args = parser().parse_args([
            "collect", "--manifest", "m", "--meter", "meter",
            "--output", "out"])
        self.assertEqual((args.profile, args.threads, args.meter_pin),
                         ("cpu-single", 1, "physical"))
        path, manifest = self.manifest()
        args = self.options(path, profile="cpu-single", threads=1)
        argv = collector_argv(args, manifest["scenes"][0], manifest,
                              self.root, self.root / "meter", self.root / "r")
        self.assertEqual(argv[argv.index("--meter-profile") + 1], "cpu-single")
        self.assertEqual(argv[argv.index("--meter-pin") + 1], "physical")

    def test_lib_and_feature_build_commands_are_explicit(self):
        for kind in ("lib", "test"):
            with (patch("performance_suite.building.run", return_value="")
                  as runner,
                  patch("performance_suite.building.cargo_executable",
                        return_value=self.root / "probe")):
                compile_target(self.root, self.root / "out", "package",
                               "target", kind, "dev", ["runtime"])
            argv = runner.call_args.args[0]
            self.assertIn("--no-run", argv)
            self.assertEqual(argv[argv.index("--features") + 1], "runtime")
            self.assertEqual("--lib" in argv, kind == "lib")

    def test_default_scene_contract_includes_algorithm_surfaces(self):
        from performance_suite.contracts import REGISTRY

        scenes = {item["id"]: item for item in registry(REGISTRY)["scenes"]}
        self.assertTrue({"syntax", "context", "tools", "storage_body_pages"}
                        <= scenes.keys())
        self.assertEqual(scenes["tools"]["features"], ["runtime"])
        self.assertEqual(scenes["storage_body_pages"]["kind"], "lib")

    def test_cpu_single_rejects_parallel_reference_requirements(self):
        path, document = self.manifest()
        document["scenes"][0]["reference_units"] = ["Up(2)"]
        registry_path = self.root / "registry.json"
        atomic_json(registry_path, {"schema_version": 1,
                                    "scenes": document["scenes"]})
        document["artifacts"]["registry"]["sha256"] = digest(registry_path)
        atomic_json(path, document)
        with self.assertRaisesRegex(Failure, "cannot supply"):
            collect(self.options(path, profile="cpu-single", threads=1))

    def test_collector_executes_argv_and_stable_reference(self):
        path, manifest = self.manifest()
        args = self.options(path)
        argv = collector_argv(
            args,
            manifest["scenes"][0],
            manifest,
            self.root,
            self.root / "meter",
            self.root / "r",
        )
        self.assertNotIn("--scenario-result", argv)
        self.assertEqual(argv[argv.index("--meter-profile") + 1], "stable")
        producer = json.loads(argv[argv.index("--scenario-command") + 1])
        self.assertEqual(producer[-1], "100")

    def test_real_subprocess_failure_keeps_logs(self):
        log = self.root / "failure.log"
        with self.assertRaisesRegex(Failure, "exited 4"):
            run(
                [sys.executable, "-c",
                 "import sys; print('failed'); sys.exit(4)"],
                log,
                5,
            )
        self.assertIn("failed", log.read_text())
        self.assertTrue(Path(str(log) + ".stderr").is_file())

    def fake_round(self, args, scene, manifest, root, meter, destination):
        destination.mkdir(parents=True)
        atomic_json(
            destination / "collect.json",
            {"collection_id": str(destination), "status": "pass"},
        )

    def test_each_round_executes_once_and_coverage_is_complete(self):
        path, _ = self.manifest()
        outputs = []
        for rounds in (5, 3):
            args = self.options(path, rounds=rounds,
                                output=str(self.root / f"set-{rounds}"))
            with patch("performance_suite.measurement.run_round",
                       side_effect=self.fake_round) as runner:
                result = collect(args)
            self.assertEqual(runner.call_count, 3 * rounds)
            outputs.extend(call.args[-1] for call in runner.call_args_list)
            self.assertEqual(result["status"], "pass")
            self.assertFalse(result["partial"])
        self.assertEqual(len(set(outputs)), 24)
        with self.assertRaises(FileExistsError):
            collect(args)

    def test_partial_and_failure_are_incomplete_and_preserved(self):
        path, _ = self.manifest()
        args = self.options(path, scene=["scene-0"])
        with patch(
            "performance_suite.measurement.run_round",
            side_effect=self.fake_round
        ):
            result = collect(args)
        self.assertEqual(result["status"], "incomplete")
        self.assertTrue(result["partial"])
        self.assertEqual(len(result["coverage"]["missing"]), 2)
        args.output = str(self.root / "failed-collection")
        with patch(
            "performance_suite.measurement.run_round",
            side_effect=Failure("producer failed"),
        ):
            with self.assertRaisesRegex(Failure, "producer failed"):
                collect(args)
        saved = json.loads((Path(args.output) / "collection.json").read_text())
        self.assertEqual(saved["status"], "incomplete")
        self.assertEqual(saved["reason"], "producer failed")
        self.assertTrue(saved["partial"])
        self.assertEqual(len(saved["coverage"]["missing"]), 3)

    def test_reused_collection_id_is_rejected(self):
        manifest_path, manifest = self.manifest(1)
        records = []
        for index in range(3):
            path = self.root / f"collect-{index}.json"
            atomic_json(path, {"collection_id": "reused"})
            records.append({"path": str(path), "sha256": digest(path)})
        path = self.root / "collection.json"
        atomic_json(
            path,
            {
                "status": "pass",
                "manifest": str(manifest_path),
                "manifest_sha256": digest(manifest_path),
                "python": manifest["python"],
                "rounds": 3,
                "required_scenes": manifest["required_scenes"],
                "scenes": {"scene-0": records},
            },
        )
        with patch(
            "performance_suite.measurement.read_collect",
            return_value={"collection_id": "reused"},
        ):
            with self.assertRaisesRegex(Failure, "reused"):
                verified_collection(path, 3)

    def test_coverage_cannot_pass_with_missing_scene(self):
        self.assertEqual(coverage(["one", "two"], ["one"])["status"],
                         "incomplete")
        candidate = {"required_scenes": ["one", "two"]}
        baseline = {
            "status": "pass",
            "required_scenes": ["one", "two"],
            "baselines": {"one": {}},
        }
        path = self.root / "baseline.json"
        atomic_json(path, baseline)
        args = SimpleNamespace(
            baseline=path,
            collection="unused",
            output=self.root / "comparison",
            enforce=False,
        )
        with patch(
            "performance_suite.measurement.verified_collection",
            return_value=candidate
        ):
            with self.assertRaisesRegex(Failure, "coverage incomplete"):
                compare_suite(args)
        report = json.loads((args.output / "comparison.json").read_text())
        self.assertEqual(report["status"], "incomplete")
        self.assertNotIn("verdict", report)


if __name__ == "__main__":
    unittest.main()
