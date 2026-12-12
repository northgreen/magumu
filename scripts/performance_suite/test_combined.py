"""Combined envelopes and real subprocess 5+3 orchestration checks."""

import copy
import json
import os
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

from performance_baseline.storage import Failure, atomic_json

from .building import freeze_scripts
from .contracts import (
    REGISTRY,
    SUITE_REVISION,
    digest,
    load_manifest,
    python_identity,
    registry,
)
from .measurement import collect, collector_argv, compare_suite, establish_suite
from .producing import (
    definition_sha,
    merge,
    produce,
    verify_combined,
)

PRODUCER = """import argparse, hashlib, os
from pathlib import Path
from test_performance_baseline import scenario
from performance_baseline.storage import atomic_json
p = argparse.ArgumentParser()
p.add_argument('--binary'); p.add_argument('--scene')
p.add_argument('--samples', type=int); p.add_argument('--output')
p.add_argument('--evidence-dir')
a = p.parse_args()
if a.evidence_dir:
    evidence = Path(a.evidence_dir)
    evidence.mkdir(parents=True)
    for name in ('terminal.log', 'history.sqlite', 'sse.jsonl'):
        (evidence / name).write_text('retained fixture evidence')
if a.scene == 'fail':
    raise SystemExit(4)
v = scenario(1000 if a.scene == 'one' else 2000)
v['binary_sha256'] = hashlib.sha256(Path(a.binary).read_bytes()).hexdigest()
v['raw_samples_ns']['input'] = list(range(v['metrics'][0]['value'],
    v['metrics'][0]['value'] + a.samples))
v['metrics'][0]['value'] = v['raw_samples_ns']['input'][94]
v['producer_pid'] = os.getpid()
v['runtime_mode'] = os.environ.get('MAGUMU_BASELINE_RUNTIME_MODE')
v['raw_samples'] = {'resident': {'unit': 'bytes', 'values': [32] * 100}}
v['metrics'].append({'id': 'resident', 'sample_key': 'resident',
    'unit': 'bytes', 'statistic': 'max', 'value': 32, 'sample_count': 100,
    'reference_unit': None, 'direction': 'exact'})
atomic_json(Path(a.output), v)
"""

METER = """#!/usr/bin/env python3
import hashlib, json, sys
from pathlib import Path
sys.path.insert(0, str(Path(__file__).parent / 'scripts'))
from test_performance_baseline import reference
v = reference()
v['configuration']['profile'] = sys.argv[sys.argv.index('--profile') + 1]
v['identity']['binary_sha256'] = hashlib.sha256(
    Path(__file__).read_bytes()).hexdigest()
Path(sys.argv[sys.argv.index('--output') + 1]).write_text(json.dumps(v))
with Path(__file__).with_name('meter-calls').open('a') as out:
    out.write('measure\\n')
"""


class CombinedTest(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.package = self.root / "package"
        self.package.mkdir()
        artifacts = {}
        source = Path(__file__).resolve().parents[2]
        freeze_scripts(source, self.package, artifacts)
        for name, relative, content in (
            ("fixture", "frozen/scripts/fixture.py", PRODUCER),
            ("app", "frozen/app", "fixture-app"),
            ("meter", "frozen/meter", METER),
        ):
            path = self.package / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(content)
            path.chmod(0o755)
            artifacts[name] = {"path": relative, "sha256": digest(path)}
        scenes = [
            {
                "id": name,
                "binary": "app",
                "argv": [
                    "{python}",
                    "{scripts}/fixture.py",
                    "--binary",
                    "{binary}",
                    "--scene",
                    name,
                    "--samples",
                    "{samples}",
                ],
            }
            for name in ("one", "two")
        ]
        registry_path = self.package / "frozen/registry.json"
        atomic_json(registry_path, {"schema_version": 1, "scenes": scenes})
        artifacts["registry"]["sha256"] = digest(registry_path)
        self.manifest = {
            "suite_revision": SUITE_REVISION,
            "python": python_identity(),
            "scenes": scenes,
            "required_scenes": ["one", "two"],
            "build_profile": "release",
            "artifacts": artifacts,
        }
        self.manifest_path = self.package / "manifest.json"
        atomic_json(self.manifest_path, self.manifest)

    def produce_options(self, name):
        return SimpleNamespace(
            manifest=str(self.manifest_path),
            samples=100,
            scene_timeout=10,
            output=str(self.root / name / "business.json"),
        )

    def test_produce_namespaces_resources_and_retains_independent_raw(self):
        args = self.produce_options("produce")
        result = produce(args)
        self.assertEqual(result["status"], "pass", result)
        self.assertEqual(set(result["raw_samples_ns"]),
                         {"one::input", "two::input"})
        self.assertNotEqual(
            result["raw_samples_ns"]["one::input"],
            result["raw_samples_ns"]["two::input"],
        )
        self.assertEqual(result["metrics"][1]["direction"], "exact")
        self.assertIsNone(result["metrics"][1]["reference_unit"])
        records = result["provenance"].values()
        pids = [record["producer"]["producer_pid"] for record in records]
        self.assertTrue(
            all(Path(record["path"]).is_file() for record in records)
        )
        self.assertEqual(len(set(pids)), 2)
        verify_combined(result, self.manifest)
        result["raw_samples_ns"]["one::input"][0] += 1
        with self.assertRaisesRegex(Failure, "disagrees"):
            verify_combined(result, self.manifest)

    def test_missing_duplicate_and_bad_business_fail(self):
        from test_performance_baseline import scenario

        sha = digest(self.package / "frozen/app")
        one = scenario()
        one["binary_sha256"] = sha
        docs = {"one": one, "two": copy.deepcopy(one)}
        records = {name: {} for name in docs}
        with self.assertRaisesRegex(Failure, "coverage incomplete"):
            merge(self.manifest, {"one": one}, records, sha)
        docs["one"]["metrics"].append(copy.deepcopy(one["metrics"][0]))
        with self.assertRaisesRegex(Failure, "duplicate metric"):
            merge(self.manifest, docs, records, sha)
        docs["one"]["metrics"].pop()
        docs["one"]["raw_samples_ns"]["input"].pop()
        with self.assertRaisesRegex(Failure, "100 raw"):
            merge(self.manifest, docs, records, sha)

    def test_build_artifact_changes_do_not_change_definition(self):
        changed = copy.deepcopy(self.manifest)
        changed["artifacts"]["app"]["sha256"] = "a" * 64
        self.assertEqual(definition_sha(changed), definition_sha(self.manifest))
        changed["scenes"][0]["argv"].append("--different-work")
        self.assertNotEqual(definition_sha(changed),
                            definition_sha(self.manifest))

    def test_failed_scene_retains_completed_and_failed_evidence(self):
        scene = self.manifest["scenes"][1]
        scene["argv"][scene["argv"].index("two")] = "fail"
        registry_path = self.package / "frozen/registry.json"
        atomic_json(
            registry_path,
            {"schema_version": 1, "scenes": self.manifest["scenes"]}
        )
        self.manifest["artifacts"]["registry"]["sha256"] = digest(registry_path)
        atomic_json(self.manifest_path, self.manifest)
        args = self.produce_options("failure")
        result = produce(args)
        self.assertEqual(result["status"], "error")
        self.assertEqual(result["code"], 4)
        self.assertEqual(result["coverage"]["missing"], ["two"])
        evidence = Path(args.output).parent / "evidence"
        self.assertTrue((evidence / "one/business.json").is_file())
        self.assertTrue((evidence / "two/producer.log.stderr").is_file())
        self.assertTrue(Path(args.output).is_file())

    def save_manifest(self):
        path = self.package / "frozen/registry.json"
        atomic_json(path, {"schema_version": 1,
                           "scenes": self.manifest["scenes"]})
        self.manifest["artifacts"]["registry"]["sha256"] = digest(path)
        atomic_json(self.manifest_path, self.manifest)

    def test_runtime_full_overrides_inherited_quick(self):
        runtime = next(scene for scene in registry(REGISTRY)["scenes"]
                       if scene["id"] == "runtime")
        self.assertEqual(runtime["env"]["MAGUMU_BASELINE_RUNTIME_MODE"],
                         "full")
        self.manifest["scenes"][0]["env"] = runtime["env"]
        self.save_manifest()
        with patch.dict(os.environ, {"MAGUMU_BASELINE_RUNTIME_MODE": "quick"}):
            result = produce(self.produce_options("runtime-full"))
        self.assertEqual(result["status"], "pass", result)
        self.assertEqual(result["provenance"]["one"]["producer"]
                         ["runtime_mode"], "full")

    def test_python_path_hash_version_are_checked_and_used(self):
        expected = copy.deepcopy(self.manifest["python"])
        for key, value in (("sha256", "0" * 64),
                           ("version", "different-version"),
                           ("path", "/missing/python")):
            self.manifest["python"] = {**expected, key: value}
            atomic_json(self.manifest_path, self.manifest)
            with self.assertRaisesRegex(Failure, "[Pp]ython"):
                load_manifest(self.manifest_path)
        self.manifest["python"] = expected
        self.save_manifest()
        args = SimpleNamespace(samples=100, profile="stable", retries=0,
                               meter_timeout=10, scenario_timeout=10,
                               threads=1, meter_pin="physical")
        with patch("sys.executable", "/different/python"):
            argv = collector_argv(args, self.manifest["scenes"][0],
                                  self.manifest, self.package,
                                  self.package / "frozen/meter",
                                  self.root / "r")
        self.assertEqual(argv[0], expected["path"])
        command = json.loads(argv[argv.index("--scenario-command") + 1])
        self.assertEqual(command[0], expected["path"])

    def test_pty_evidence_survives_combined_and_single_scene_production(self):
        self.manifest["scenes"][0]["id"] = "pty"
        self.manifest["required_scenes"] = ["pty", "two"]
        self.save_manifest()
        for selected in (None, "pty"):
            args = self.produce_options(f"pty-{selected}")
            args.scene = selected
            result = produce(args)
            self.assertEqual(result["status"], "pass", result)
            root = Path(args.output).parent / "evidence/pty/pty"
            for name in ("terminal.log", "history.sqlite", "sse.jsonl"):
                self.assertTrue((root / name).is_file())
        args = SimpleNamespace(
            manifest=self.manifest_path, samples=100, profile="stable",
            retries=0, meter_timeout=10, scenario_timeout=10,
            threads=1, meter_pin="physical")
        argv = collector_argv(args, self.manifest["scenes"][0], self.manifest,
                              self.package, self.package / "frozen/meter",
                              self.root / "single-round")
        command = json.loads(argv[argv.index("--scenario-command") + 1])
        self.assertIn("produce", command)
        self.assertEqual(command[command.index("--scene") + 1], "pty")

    def test_actual_combined_five_three_establish_compare(self):
        def options(rounds):
            return SimpleNamespace(
                manifest=str(self.manifest_path),
                scene=None,
                combined=True,
                scene_timeout=10,
                samples=100,
                rounds=rounds,
                profile="stable",
                threads=1,
                meter_pin="physical",
                retries=0,
                meter_timeout=10,
                scenario_timeout=30,
                round_timeout=60,
                meter=str(self.package / "frozen/meter"),
                output=str(self.root / f"rounds-{rounds}"),
            )

        for rounds in (5, 3):
            result = collect(options(rounds))
            self.assertEqual(result["status"], "pass")
            self.assertEqual(result["required_scenes"], ["suite"])
            self.assertEqual(result["producer_coverage"]["completed"],
                             ["one", "two"])
            self.assertEqual(len(result["scenes"]["suite"]), rounds)
        calls = self.package / "frozen/meter-calls"
        self.assertEqual(len(calls.read_text().splitlines()), 16)
        learned = self.root / "learned"
        establish_suite(
            SimpleNamespace(
                collection=self.root / "rounds-5/collection.json",
                output=learned
            )
        )
        report = compare_suite(
            SimpleNamespace(
                collection=self.root / "rounds-3/collection.json",
                baseline=learned / "suite-baseline.json",
                output=self.root / "comparison",
                enforce=False,
            )
        )
        self.assertEqual(report["verdict"], "pass")
        self.assertEqual(len(report["scenes"]["suite"]["metrics"]), 4)
