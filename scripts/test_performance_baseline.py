"""Deterministic randomized and subprocess checks for the baseline runner."""

import copy
import ctypes
import io
import json
import math
import os
import random
import signal
import subprocess
import sys
import tempfile
import time
import unittest
import uuid
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from statistics import median
from unittest.mock import patch

from performance_baseline.cli import main
from performance_baseline.collection import run_command
from performance_baseline.comparison import (
    compare,
    establish,
    parsed_collect,
    read_baseline,
)
from performance_baseline.contracts import calibration, meter
from performance_baseline.processes import (
    ProcessIdentity,
    process_identity,
    signal_owned,
)
from performance_baseline.scenarios import business
from performance_baseline.storage import Failure, atomic_json, loads, sha256

GROUPS = [
    ("Ui", "integer"),
    ("Uf", "floating"),
    ("Uv", "vector"),
    ("Uc", "control"),
    ("Um", "memory"),
    ("Uq", "cooperation"),
    ("Up_1", "parallel"),
]


def reference(scale=100, frozen=True):
    samples = []
    members = {}
    for unit, group in GROUPS:
        name = f"{group}.test"
        samples.append(
            {
                "id": name,
                "group": group,
                "status": "pass",
                "required": True,
                "correctness": True,
                "median_ns": scale,
                "mad_ns": 0,
                "raw_ns": [scale] * 9,
                "raw_batch_ns": [scale * 2] * 9,
                "batch_repeats": 2,
                "work_units": 16,
                "working_set_bytes": 0,
                "threads": 1,
                "mode": "fixed_total",
            }
        )
        members[unit] = [name]
    members["Us"] = ["Ui", "Uf", "Uv", "Uc", "Um"]
    return {
        "schema_version": 1,
        "status": "pass",
        "identity": {
            "suite_revision": "test-2026",
            "kernel_revision": "test-kernel",
            "manifest_sha256": "a" * 64,
            "binary_sha256": "b" * 64,
            "build_identity": "C17-O0",
            "isa_profile": "sse2",
            "unit_members": members,
            "stability": "frozen" if frozen else "experimental",
        },
        "environment": {
            "machine_id": "host-test",
            "os": "Linux-test",
            "cpu": "x86-test",
            "microcode": "test-microcode",
            "affinity": [0],
            "quota": 1,
            "clock": "MONOTONIC_RAW",
        },
        "configuration": {"profile": "quick", "threads": 1},
        "samples": samples,
        "units_ns": {unit: scale for unit in members},
    }


def scenario(value=1000):
    return {
        "schema_version": 1,
        "status": "pass",
        "identity": {
            "scenario_revision": "test-2026",
            "workload": {"events": 100},
            "build_profile": "release",
            "measurement_protocol": "nearest-rank-2026-v1",
        },
        "timing": {
            "clock": "monotonic",
            "resolution_ns": 1,
            "observation_interval_ns": 1,
        },
        "raw_samples_ns": {"input": [value] * 100},
        "binary_sha256": "c" * 64,
        "metrics": [
            {
                "id": "input",
                "statistic": "p95",
                "unit": "ns",
                "value": value,
                "resolution_ns": 1,
                "reference_unit": "Us",
                "sample_key": "input",
                "sample_count": 100,
            }
        ],
        "correctness": {"passed": True},
    }


def collected(value=1000, ref=100):
    before, after, measured = reference(ref), reference(ref), scenario(value)
    return {
        "schema_version": 1,
        "kind": "collect",
        "status": "pass",
        "collection_id": uuid.uuid4().hex,
        "before": before,
        "after": after,
        "business": measured,
        "calibration": calibration(before, after, measured),
    }


def baseline(values=None):
    return {
        "schema_version": 1,
        "kind": "baseline",
        "status": "pass",
        "collects": [collected(v) for v in (values or [1000] * 5)],
    }


def invoke(argv):
    stdout, stderr = io.StringIO(), io.StringIO()
    with redirect_stdout(stdout), redirect_stderr(stderr):
        code = main(argv)
    return (
        code,
        loads(stdout.getvalue()) if stdout.getvalue() else None,
        stderr.getvalue(),
    )


def persist_collect(directory, value):
    directory.mkdir()
    value = copy.deepcopy(value)
    value["references"] = {}
    for key in ("before", "after", "business"):
        path = directory / f"{key}.json"
        atomic_json(path, value[key])
        value["references"][key] = {"path": path.name, "sha256": sha256(path)}
    atomic_json(directory / "collect.json", value)
    return directory


class DecisionTests(unittest.TestCase):
    def test_business_digests_in_identity_are_compared_objects(self):
        old = baseline()
        new = [collected() for _ in range(3)]
        for values, digest in ((old["collects"], "c" * 64), (new, "d" * 64)):
            for value in values:
                value["business"]["binary_sha256"] = digest
                value["business"]["identity"].update(
                    binary_sha256=digest, business_binary_sha256=digest
                )
        self.assertEqual(compare(old, new)["verdict"], "pass")

    def test_noise_and_resolution_dominate_independently(self):
        rng = random.Random(772026)
        for _ in range(40):
            old = [rng.uniform(500, 1500) for _ in range(5)]
            new = [rng.uniform(500, 2000) for _ in range(3)]
            resolution = rng.uniform(1, 600)
            base = baseline(old)
            candidates = [collected(v) for v in new]
            for value in [*base["collects"], *candidates]:
                value["business"]["metrics"][0]["resolution_ns"] = resolution
                value["calibration"] = calibration(
                    value["before"], value["after"], value["business"]
                )
            center = median(old)
            noise = median(abs(v - center) for v in old)
            cutoff = center + max(0.1 * center, 3 * noise, resolution)
            expected = sum(value > cutoff for value in new) >= 2
            report = compare(base, candidates)
            self.assertEqual(report["verdict"] == "regression", expected)

    def test_randomized_raw_threshold_and_two_of_three(self):
        rng = random.Random(20261212)
        for _ in range(120):
            center = rng.uniform(100, 100000)
            old = [center * rng.uniform(0.98, 1.02) for _ in range(5)]
            new = [center * rng.uniform(0.9, 1.3) for _ in range(3)]
            base = median(old)
            noise = median(abs(v - base) for v in old)
            expected = (
                sum(v - base > max(0.1 * base, 3 * noise, 1) for v in new) >= 2
            )
            report = compare(baseline(old), [collected(v) for v in new])
            self.assertEqual(report["verdict"] == "regression", expected)

    def test_reference_shift_overrides_raw_regression(self):
        for ref in (90, 110):
            report = compare(
                baseline(), [collected(1400, ref) for _ in range(3)]
            )
            self.assertEqual(report["verdict"], "inconclusive")
            self.assertIn("reference_shift", report["reasons"])
            self.assertTrue(report["metrics"][0]["regression"])

    def test_normalized_only_and_single_outlier(self):
        report = compare(baseline(), [collected(1080, 96) for _ in range(3)])
        self.assertEqual(report["verdict"], "inconclusive")
        self.assertIn("normalized_only", report["reasons"])
        report = compare(baseline(), [collected(v) for v in (2000, 1000, 1000)])
        self.assertEqual(report["verdict"], "pass")

    def test_absolute_limit_independent_of_relative_threshold(self):
        old, new = baseline(), [collected(1001) for _ in range(3)]
        for value in [*old["collects"], *new]:
            value["business"]["metrics"][0]["absolute_limit_ns"] = 1000
            value["calibration"] = calibration(
                value["before"], value["after"], value["business"]
            )
        self.assertEqual(compare(old, new)["verdict"], "regression")

    def test_incompatible_machine_and_scenario_and_required_ids(self):
        for target in ("machine", "scenario", "kernel", "metric"):
            new = [collected() for _ in range(3)]
            for value in new:
                for name in ("before", "after"):
                    if target == "machine":
                        value[name]["environment"]["machine_id"] = "other"
                    if target == "kernel":
                        value[name]["identity"]["kernel_revision"] = "other"
                if target == "scenario":
                    value["business"]["identity"]["workload"] = {"events": 101}
                if target == "metric":
                    value["business"]["metrics"][0]["id"] = "other"
                value["calibration"] = calibration(
                    value["before"], value["after"], value["business"]
                )
            with self.assertRaises(Failure) as raised:
                compare(baseline(), new)
            self.assertEqual(raised.exception.code, 8)

    def test_binary_is_compared_object_and_enforce_requires_frozen(self):
        new = [collected(1200) for _ in range(3)]
        for value in new:
            value["business"]["binary_sha256"] = "d" * 64
        self.assertEqual(
            compare(baseline(), new, True)["verdict"], "regression"
        )
        old = baseline()
        for value in [*old["collects"], *new]:
            for side in ("before", "after"):
                value[side]["identity"]["stability"] = "experimental"
        self.assertEqual(compare(old, new)["verdict"], "regression")
        with self.assertRaises(Failure):
            compare(old, new, True)


class ContractTests(unittest.TestCase):
    def test_zero_observation_interval_is_valid_for_synchronous_timing(self):
        value = scenario()
        value["timing"]["observation_interval_ns"] = 0
        self.assertEqual(
            business(value)["timing"]["observation_interval_ns"], 0
        )
        old, new = baseline(), [collected() for _ in range(3)]
        for item in [*old["collects"], *new]:
            item["business"]["timing"]["observation_interval_ns"] = 0
        self.assertEqual(compare(old, new)["verdict"], "pass")
        value["timing"]["observation_interval_ns"] = -1
        with self.assertRaises(Failure):
            business(value)
        value["timing"].update(observation_interval_ns=0, resolution_ns=0)
        with self.assertRaises(Failure):
            business(value)

    def test_meter_rejects_flat_unit_members(self):
        value = reference()
        flattened = [
            s["id"]
            for s in value["samples"]
            if s["group"]
            in ("integer", "floating", "vector", "control", "memory")
        ]
        value["identity"]["unit_members"] = {"Us": flattened}
        with self.assertRaises(Failure):
            meter(value)
        value = reference()
        meter(value)
        calibrated = calibration(value, value, scenario())
        self.assertAlmostEqual(calibrated["units_ns"]["Us"], 100)
        value["identity"]["unit_members"]["Us"].pop()
        with self.assertRaises(Failure):
            meter(value)

    def test_raw_ns_has_one_semantics_and_raw_batch_is_required(self):
        for repeats in (1, 2, 7, 101):
            value = reference()
            for item in value["samples"]:
                item["batch_repeats"] = repeats
                item["raw_batch_ns"] = [100 * repeats] * 9
            meter(value)
            if repeats > 1:
                invalid = copy.deepcopy(value)
                for item in invalid["samples"]:
                    item["raw_ns"] = item["raw_batch_ns"]
                with self.assertRaises(Failure):
                    meter(invalid)
            del value["samples"][0]["raw_batch_ns"]
            with self.assertRaises(Failure):
                meter(value)

    def test_random_raw_nearest_rank_for_all_statistics(self):
        rng = random.Random(20261212)
        for _ in range(25):
            samples = [rng.randrange(1, 100000) for _ in range(100)]
            for statistic, position in (
                ("p50", 49),
                ("median", 49),
                ("p95", 94),
                ("p99", 98),
                ("max", 99),
            ):
                value = scenario()
                value["raw_samples_ns"]["input"] = samples
                metric = value["metrics"][0]
                metric["statistic"] = statistic
                metric["value"] = sorted(samples)[position]
                self.assertEqual(
                    business(value)["metrics"][0]["value"],
                    sorted(samples)[position],
                )
                metric["value"] += 1
                with self.assertRaises(Failure):
                    business(value)

    def test_p99_nearest_rank_for_non_round_sample_counts(self):
        rng = random.Random(992026)
        for count, expected in ((100, 99), (101, 100), (137, 136), (200, 198)):
            samples = list(range(1, count + 1))
            rng.shuffle(samples)
            value = scenario()
            value["raw_samples_ns"]["input"] = samples
            metric = value["metrics"][0]
            metric.update(statistic="p99", value=expected, sample_count=count)
            self.assertEqual(business(value)["metrics"][0]["value"], expected)
            metric["value"] = max(samples)
            with self.assertRaises(Failure):
                business(value)

    def test_raw_series_count_key_and_timing_are_mandatory(self):
        for key in ("raw_samples_ns", "timing"):
            value = scenario()
            del value[key]
            with self.assertRaises(Failure):
                business(value)
        for key in ("sample_key", "sample_count"):
            value = scenario()
            del value["metrics"][0][key]
            with self.assertRaises(Failure):
                business(value)
        for count in (0, 99, 101):
            value = scenario()
            value["metrics"][0]["sample_count"] = count
            with self.assertRaises(Failure):
                business(value)
        value = scenario()
        value["raw_samples_ns"]["input"] = [1] * 99
        with self.assertRaises(Failure):
            business(value)

    def test_protocol_and_timing_are_strict_identity(self):
        for key in ("protocol", "timing", "microcode"):
            new = [collected() for _ in range(3)]
            for value in new:
                if key == "protocol":
                    value["business"]["identity"]["measurement_protocol"] = "v2"
                elif key == "timing":
                    value["business"]["timing"]["observation_interval_ns"] = 2
                    value["business"]["metrics"][0]["resolution_ns"] = 2
                    value["calibration"] = calibration(
                        value["before"], value["after"], value["business"]
                    )
                else:
                    for side in ("before", "after"):
                        value[side]["environment"]["microcode"] = "new"
            with self.assertRaises(Failure) as raised:
                compare(baseline(), new)
            self.assertEqual(raised.exception.code, 8)

    def test_metric_resolution_covers_clock_and_observation_interval(self):
        for clock, interval in ((1, 10_000_000), (10_000_000, 1)):
            with self.subTest(clock=clock, interval=interval):
                value = scenario()
                value["timing"].update(
                    resolution_ns=clock, observation_interval_ns=interval
                )
                metric = value["metrics"][0]
                metric["resolution_ns"] = 1
                with self.assertRaises(Failure) as raised:
                    business(value)
                self.assertIn("resolution", str(raised.exception))
                metric["resolution_ns"] = max(clock, interval)
                self.assertEqual(business(value)["metrics"][0], metric)
                metric["resolution_ns"] -= 1
                with self.assertRaises(Failure):
                    business(value)

    def test_unavailable_microcode_requires_reason_and_is_inconclusive(self):
        value = reference()
        del value["environment"]["microcode"]
        with self.assertRaises(Failure):
            meter(value)
        old, new = baseline(), [collected() for _ in range(3)]
        for item in [*old["collects"], *new]:
            for side in ("before", "after"):
                env = item[side]["environment"]
                env["microcode"] = None
                env["microcode_reason"] = "unavailable in test environment"
        report = compare(old, new)
        self.assertEqual(report["verdict"], "inconclusive")
        self.assertIn("strict_identity_unavailable", report["reasons"])

    def test_cooperation_mad_cannot_pass(self):
        before, after = reference(), reference()
        for value in (before, after):
            sample = next(
                s for s in value["samples"] if s["group"] == "cooperation"
            )
            sample["raw_ns"] = [80] * 4 + [100] + [120] * 4
            sample["raw_batch_ns"] = [160] * 4 + [200] + [240] * 4
            sample["mad_ns"] = 20
            meter(value)
        with self.assertRaises(Failure) as raised:
            calibration(before, after, scenario())
        self.assertEqual(raised.exception.code, 5)

    def test_strict_json_random_nonfinite_and_duplicates(self):
        for data in (
            '{"x":1,"x":2}',
            '{"x":NaN}',
            '{"x":Infinity}',
            '{"x":-Infinity}',
            '{"x":1e999}',
            '{"x":[1e999]}',
        ):
            with self.assertRaises(Failure):
                loads(data)

    def test_missing_fields_and_forged_unit_members(self):
        for field in reference():
            value = reference()
            del value[field]
            with self.assertRaises(Failure):
                meter(value)
        for change in ("missing", "duplicate", "wrong_group"):
            value = reference()
            members = value["identity"]["unit_members"]["Ui"]
            if change == "missing":
                members.clear()
            elif change == "duplicate":
                members.append(members[0])
            else:
                members[0] = "memory.test"
            with self.assertRaises(Failure):
                meter(value)
        value = reference()
        value["samples"].pop()
        with self.assertRaises(Failure):
            meter(value)

    def test_required_unsupported_and_incomplete_and_error(self):
        for status, code in (
            ("unsupported", 6),
            ("incomplete", 6),
            ("error", 4),
        ):
            value = reference()
            value["samples"][0]["status"] = status
            with self.assertRaises(Failure) as raised:
                meter(value)
            self.assertEqual(raised.exception.code, code)
        value = scenario()
        value["correctness"]["passed"] = False
        with self.assertRaises(Failure) as raised:
            business(value)
        self.assertEqual(raised.exception.code, 4)

    def test_null_machine_is_never_comparable(self):
        for key in ("machine_id", "affinity", "quota", "clock"):
            value = reference()
            value["environment"][key] = None
            with self.assertRaises(Failure) as raised:
                meter(value)
            self.assertEqual(raised.exception.code, 8)

    def test_units_average_members_before_equal_group_weighting(self):
        first, second = reference(), reference()
        extra = copy.deepcopy(first["samples"][0])
        extra["id"] = "integer.extra"
        for result in (first, second):
            result["samples"].append(copy.deepcopy(extra))
            result["identity"]["unit_members"]["Ui"].append(extra["id"])
        # A 4% change in one integer member and a distinct group scale.
        first["samples"][0]["median_ns"] = 10000
        second["samples"][0]["median_ns"] = 10400
        for result in (first, second):
            sample = result["samples"][0]
            sample["raw_ns"] = [sample["median_ns"]] * 9
            sample["raw_batch_ns"] = [sample["median_ns"] * 2] * 9
            result["units_ns"]["Ui"] = (sample["median_ns"] * 100) ** 0.5
            result["units_ns"]["Us"] = (
                result["units_ns"]["Ui"] * 100**4
            ) ** 0.2
            meter(result)
        result = calibration(first, second, scenario())
        integer_unit = math.sqrt(10200 * 100)
        expected = (integer_unit * 100**4) ** (1 / 5)
        self.assertAlmostEqual(result["units_ns"]["Us"], expected)
        averaged_us = (first["units_ns"]["Us"] + second["units_ns"]["Us"]) / 2
        self.assertGreater(abs(expected - averaged_us), 1e-5)
        wrong = math.sqrt(10200 * 100**6) ** (2 / 7)
        self.assertGreater(abs(expected - wrong), 1)

    def test_drift_and_mad_and_calibration_tampering(self):
        with self.assertRaises(Failure) as raised:
            calibration(reference(), reference(106), scenario())
        self.assertEqual(raised.exception.code, 5)
        value = reference()
        value["samples"][0]["mad_ns"] = 6
        with self.assertRaises(Failure):
            meter(value)
        value = collected()
        value["calibration"]["units_ns"]["Us"] = 1
        with self.assertRaises(Failure):
            parsed_collect(value)


class FilesAndCliTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix="perf-baseline-")
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)

    @unittest.skipUnless(sys.platform.startswith("linux"), "Linux subreaper")
    def test_immediate_fork_exit_adopts_setsid_child_and_reaps_it(self):
        def subreaper_flag():
            flag = ctypes.c_int()
            self.assertEqual(
                ctypes.CDLL(None).prctl(37, ctypes.byref(flag), 0, 0, 0), 0
            )
            return flag.value

        before = subreaper_flag()
        for index in range(3):
            directory = self.root / f"immediate-{index}"
            directory.mkdir()
            metadata = directory / "child.json"
            output = directory / "result.json"
            script = directory / "fork.py"
            script.write_text(
                "import json,os,pathlib,signal,time\n"
                "root,owner=os.getpid(),os.getppid()\n"
                "read,write=os.pipe()\n"
                "child=os.fork()\n"
                "if child:\n"
                " os.close(write);os.read(read,1)\n"
                f" pathlib.Path({str(output)!r}).write_text('{{}}')\n"
                " os._exit(0)\n"
                "os.close(read);os.setsid()\n"
                "signal.signal(signal.SIGTERM,signal.SIG_IGN)\n"
                "os.write(write,b'r');os.close(write)\n"
                "while os.getppid()==root: time.sleep(.001)\n"
                f"pathlib.Path({str(metadata)!r}).write_text(json.dumps("
                "{'pid':os.getpid(),'before':owner,'after':os.getppid()}))\n"
                "time.sleep(60)\n"
            )
            with redirect_stderr(io.StringIO()):
                run_command([sys.executable, str(script)], output, 5)
            adopted = loads(metadata.read_text())
            self.assertEqual(adopted["before"], adopted["after"])
            self.assertNotIn(adopted["after"], (1, os.getpid()))
            self.assertIsNone(process_identity(adopted["pid"]))
        self.assertEqual(subreaper_flag(), before)

    def test_supervisor_preserves_output_and_producer_exit_codes(self):
        for code in (0, 4, 5, 6, 7, 8, 130):
            output = self.root / f"exit-{code}.json"
            source = (
                "import pathlib,sys;"
                f"pathlib.Path({str(output)!r}).write_text('{{}}');"
                "print('producer stdout');"
                "print('producer stderr',file=sys.stderr);"
                f"sys.exit({code})"
            )
            with self.subTest(code=code), redirect_stderr(io.StringIO()):
                if code == 0:
                    run_command([sys.executable, "-c", source], output, 5)
                else:
                    with self.assertRaises(Failure) as failure:
                        run_command([sys.executable, "-c", source], output, 5)
                    self.assertEqual(failure.exception.code, code)
                self.assertEqual(
                    Path(str(output) + ".stdout").read_text(),
                    "producer stdout\n",
                )
                self.assertEqual(
                    Path(str(output) + ".stderr").read_text(),
                    "producer stderr\n",
                )

    def assert_stopped(self, pid):
        current = process_identity(pid)
        self.assertTrue(
            current is None or current.state in ("Z", "X"),
            f"owned PID {pid} is still running",
        )

    @unittest.skipUnless(sys.platform.startswith("linux"), "Linux /proc")
    def test_reused_pid_is_never_signalled(self):
        original = ProcessIdentity(123456, 10, 100, "S")
        reused = ProcessIdentity(123456, 20, 101, "S")
        module = "performance_baseline.processes"
        with (
            patch(module + ".process_identity", return_value=reused),
            patch(module + ".os.pidfd_open", return_value=42, create=True),
            patch(module + ".os.close") as close,
            patch(module + ".signal.pidfd_send_signal", create=True) as send,
            patch(module + ".os.kill") as kill,
        ):
            signal_owned(original, signal.SIGKILL)
            send.assert_not_called()
            kill.assert_not_called()
            close.assert_called_once_with(42)

    @unittest.skipUnless(sys.platform.startswith("linux"), "Linux /proc")
    def test_timeout_cleans_setsid_child_after_producer_finally(self):
        pidfile = self.root / "detached-pids"
        marker = self.root / "finally"
        script = self.root / "detached.py"
        script.write_text(
            "import os,pathlib,signal,subprocess,sys,time\n"
            "def stop(*args): raise SystemExit(0)\n"
            "signal.signal(signal.SIGTERM,stop)\n"
            "child=subprocess.Popen([sys.executable,'-c','import signal,time;"
            "signal.signal(signal.SIGTERM,signal.SIG_IGN);time.sleep(60)'],"
            "start_new_session=True)\n"
            f"pathlib.Path({str(pidfile)!r}).write_text("
            "str(os.getpid())+' '+str(child.pid))\n"
            "try: time.sleep(60)\n"
            "finally:\n"
            f" pathlib.Path({str(marker)!r}).write_text('finally completed')\n"
            " child.terminate()\n"
            " try: child.wait(timeout=.1)\n"
            " except subprocess.TimeoutExpired: pass\n"
        )
        with redirect_stderr(io.StringIO()), self.assertRaises(Failure) as got:
            run_command([sys.executable, str(script)], self.root / "out", 2)
        self.assertEqual(got.exception.code, 6)
        self.assertEqual(marker.read_text(), "finally completed")
        parent, child = map(int, pidfile.read_text().split())
        self.assert_stopped(parent)
        self.assert_stopped(child)

    @unittest.skipUnless(sys.platform.startswith("linux"), "Linux /proc")
    def test_normal_exit_cleans_tracked_setsid_child_and_preserves_unrelated(
        self,
    ):
        pidfile = self.root / "detached-child"
        output = self.root / "result.json"
        script = self.root / "exit.py"
        script.write_text(
            "import pathlib,subprocess,sys,time\n"
            "child=subprocess.Popen([sys.executable,'-c','import time;"
            "time.sleep(60)'],start_new_session=True)\n"
            f"pathlib.Path({str(pidfile)!r}).write_text(str(child.pid))\n"
            "time.sleep(.25)\n"
            f"pathlib.Path({str(output)!r}).write_text('{{}}')\n"
        )
        unrelated = subprocess.Popen(
            [sys.executable, "-c", "import time;time.sleep(60)"],
            start_new_session=True,
        )
        try:
            with redirect_stderr(io.StringIO()):
                run_command([sys.executable, str(script)], output, 5)
            self.assert_stopped(int(pidfile.read_text()))
            self.assertIsNone(unrelated.poll())
        finally:
            unrelated.kill()
            unrelated.wait()

    def test_compare_restores_saved_failure_codes_before_success_fields(self):
        base = self.root / "baseline.json"
        atomic_json(base, baseline())
        saved = self.root / "failed.json"
        cases = [
            ({"status": "correctness_error"}, 4),
            ({"status": "environment_unstable"}, 5),
            ({"status": "cancelled"}, 130),
            ({"status": "incomplete"}, 6),
            ({"status": "error"}, 7),
            ({"status": "unknown", "code": 8}, 7),
            ({"status": "correctness_error", "code": 7}, 4),
            ({"status": "incomplete", "code": 4}, 6),
            ({"status": "error", "reason": "business correctness failure"}, 4),
            ({"status": "error", "reason": "collection cancelled"}, 130),
        ]
        cases.extend(
            ({"status": "error", "code": code}, code)
            for code in (4, 5, 6, 7, 130)
        )
        for document, expected in cases:
            with self.subTest(document=document):
                document.setdefault("reason", "saved failure detail")
                atomic_json(saved, document)
                code, report, stderr = invoke(
                    [
                        "compare",
                        "--baseline",
                        str(base),
                        "--candidate",
                        str(saved),
                    ]
                )
                self.assertEqual(code, expected, stderr)
                self.assertEqual(report["reason"], document["reason"])
                self.assertNotIn("Traceback", stderr)

    def test_compare_pass_with_missing_measurements_returns_incomplete(self):
        base = self.root / "baseline.json"
        atomic_json(base, baseline())
        saved = self.root / "missing.json"
        for key in (
            "collection_id",
            "before",
            "after",
            "business",
            "calibration",
            "references",
        ):
            for missing in ("absent", "null", "empty"):
                with self.subTest(key=key, missing=missing):
                    value = collected()
                    if missing == "absent":
                        value.pop(key, None)
                    else:
                        value[key] = None if missing == "null" else {}
                    atomic_json(saved, value)
                    code, report, stderr = invoke(
                        [
                            "compare",
                            "--baseline",
                            str(base),
                            "--candidate",
                            str(saved),
                        ]
                    )
                    self.assertEqual(code, 6, stderr)
                    self.assertEqual(report["status"], "incomplete")

    def test_compare_missing_nested_or_raw_file_returns_incomplete(self):
        base = self.root / "baseline.json"
        atomic_json(base, baseline())
        for index, key in enumerate(
            (
                "sample_raw",
                "sample_batch",
                "business_raw",
                "timing",
                "reference",
                "raw_file",
            )
        ):
            directory = persist_collect(
                self.root / f"missing-{index}", collected()
            )
            saved = directory / "collect.json"
            value = loads(saved.read_text())
            if key == "sample_raw":
                del value["before"]["samples"][0]["raw_ns"]
            elif key == "sample_batch":
                del value["before"]["samples"][0]["raw_batch_ns"]
            elif key == "business_raw":
                del value["business"]["raw_samples_ns"]
            elif key == "timing":
                del value["business"]["timing"]["observation_interval_ns"]
            elif key == "reference":
                del value["references"]["before"]["path"]
            else:
                (directory / "before.json").unlink()
            atomic_json(saved, value)
            with self.subTest(key=key):
                code, report, stderr = invoke(
                    [
                        "compare",
                        "--baseline",
                        str(base),
                        "--candidate",
                        str(directory),
                    ]
                )
                self.assertEqual(code, 6, stderr)
                self.assertEqual(report["status"], "incomplete")

    def test_compare_rejects_polling_interval_precision_forgery(self):
        base = self.root / "baseline.json"
        atomic_json(base, baseline())
        value = collected(1200)
        value["business"]["timing"]["observation_interval_ns"] = 10_000_000
        directory = persist_collect(self.root / "forged-resolution", value)
        code, report, stderr = invoke(
            ["compare", "--baseline", str(base), "--candidate", str(directory)]
        )
        self.assertEqual(code, 7, stderr)
        self.assertIn("observation resolution", report["reason"])

    def test_baseline_explicit_backup_and_cli_learn_enforce(self):
        old = [
            persist_collect(self.root / f"b{i}", collected()) for i in range(5)
        ]
        path = self.root / "named.json"
        establish(old, path, "named")
        snapshot = path.read_bytes()
        with self.assertRaises(Failure):
            establish(old, path)
        establish(old, path, "updated", True)
        backups = list(self.root.glob("named.json.backup-*.json"))
        self.assertEqual(len(backups), 1)
        self.assertEqual(loads(backups[0].read_text()), loads(snapshot))
        new = [
            persist_collect(self.root / f"c{i}", collected(1300))
            for i in range(3)
        ]
        argv = [
            "compare",
            "--baseline",
            str(path),
            "--candidate",
            *map(str, new),
        ]
        self.assertEqual(invoke(argv)[0], 0)
        self.assertEqual(invoke([*argv, "--enforce"])[0], 1)
        before = path.read_bytes()
        self.assertEqual(invoke([*argv, "--output", str(path)])[0], 2)
        self.assertEqual(path.read_bytes(), before)
        self.assertEqual(len(read_baseline(path)["collects"]), 5)

    def test_collect_subprocess_contract_and_three_stage_order(self):
        producer = self.root / "producer.py"
        atomic_json(self.root / "meter.json", reference())
        atomic_json(self.root / "business.json", scenario())
        producer.write_text(
            "#!/usr/bin/env python3\nimport sys,json,hashlib,pathlib\n"
            "root=pathlib.Path(__file__).parent\n"
            "meter='measure' in sys.argv\n"
            "name='meter' if meter else 'business'\n"
            "v=json.loads((root/(name+'.json')).read_text())\n"
            "if meter: v['identity']['binary_sha256']="
            "hashlib.sha256(pathlib.Path(__file__).read_bytes()).hexdigest()\n"
            "with (root/'order').open('a') as f: f.write(name+'\\n')\n"
            "pathlib.Path(sys.argv[sys.argv.index('--output')+1])"
            ".write_text(json.dumps(v))\n"
        )
        producer.chmod(0o755)
        command = json.dumps([sys.executable, str(producer)])
        argv = [
            "collect",
            "--meter",
            str(producer),
            "--scenario-command",
            command,
            "--output",
            str(self.root / "out"),
        ]
        code, result, stderr = invoke(argv)
        self.assertEqual(code, 0, stderr)
        self.assertEqual(result["status"], "pass")
        self.assertEqual(
            (self.root / "order").read_text().splitlines(),
            ["meter", "business", "meter"],
        )
        self.assertEqual(invoke(argv)[0], 2)
        bad_business = scenario()
        bad_business["correctness"]["passed"] = False
        atomic_json(self.root / "business.json", bad_business)
        failed_directory = self.root / "failed-behavior"
        code, _, stderr = invoke([*argv[:-1], str(failed_directory)])
        self.assertEqual(code, 4, stderr)
        saved = loads((failed_directory / "collect.json").read_text())
        self.assertEqual(saved["code"], 4)
        base = self.root / "baseline.json"
        atomic_json(base, baseline())
        code, _, stderr = invoke(
            [
                "compare",
                "--baseline",
                str(base),
                "--candidate",
                str(failed_directory),
            ]
        )
        self.assertEqual(code, 4, stderr)

    def test_bad_arguments_readable_without_traceback(self):
        for argv in (
            ["collect"],
            ["learn"],
            ["unknown"],
            [
                "collect",
                "--meter",
                "x",
                "--output",
                "x",
                "--scenario-command",
                '["echo",null]',
            ],
        ):
            code, _, stderr = invoke(argv)
            self.assertEqual(code, 2)
            self.assertNotIn("Traceback", stderr)

    def test_unstable_collect_stops_after_two_retries(self):
        producer = self.root / "unstable.py"
        atomic_json(self.root / "meter.json", reference())
        fixture = self.root / "business.json"
        atomic_json(fixture, scenario())
        counter = self.root / "counter"
        producer.write_text(
            "#!/usr/bin/env python3\n"
            "import sys,json,hashlib,pathlib\n"
            "root=pathlib.Path(__file__).parent\n"
            "counter=root/'counter'\n"
            "n=int(counter.read_text()) if counter.exists() else 0\n"
            "counter.write_text(str(n+1))\n"
            "v=json.loads((root/'meter.json').read_text())\n"
            "v['identity']['binary_sha256']="
            "hashlib.sha256(pathlib.Path(__file__).read_bytes()).hexdigest()\n"
            "if n%2:\n"
            " for s in v['samples']:\n"
            "  s['median_ns']=120;s['raw_ns']=[120]*9\n"
            "  s['raw_batch_ns']=[240]*9\n"
            " v['units_ns']={k:120 for k in v['units_ns']}\n"
            "pathlib.Path(sys.argv[sys.argv.index('--output')+1])"
            ".write_text(json.dumps(v))\n"
        )
        producer.chmod(0o755)
        output = self.root / "unstable"
        code, result, stderr = invoke(
            [
                "collect",
                "--meter",
                str(producer),
                "--scenario-result",
                str(fixture),
                "--output",
                str(output),
            ]
        )
        self.assertEqual(code, 5, stderr)
        self.assertEqual(result["status"], "environment_unstable")
        saved = loads((output / "collect.json").read_text())
        self.assertEqual(len(saved["attempts"]), 3)
        self.assertEqual(saved["code"], 5)
        self.assertEqual(int(counter.read_text()), 6)
        self.assertEqual(len(list(output.glob("attempt-*/before.json"))), 3)

    def test_wrong_business_behavior_always_fails_in_learn(self):
        value = collected()
        value["business"]["correctness"]["passed"] = False
        with self.assertRaises(Failure) as raised:
            compare(baseline(), [value, collected(), collected()])
        self.assertEqual(raised.exception.code, 4)

    @unittest.skipUnless(sys.platform.startswith("linux"), "Linux /proc")
    def test_sigterm_cli_cancels_meter_and_reports_cancellation(self):
        pidfile = self.root / "meter-pid"
        ready = self.root / "ready"
        meter_script = self.root / "meter"
        meter_script.write_text(
            "#!/usr/bin/env python3\n"
            "import os,pathlib,subprocess,sys,time\n"
            "child=subprocess.Popen([sys.executable,'-c','import time;"
            "time.sleep(60)'],start_new_session=True)\n"
            f"pathlib.Path({str(pidfile)!r}).write_text("
            "str(os.getpid())+' '+str(child.pid))\n"
            f"pathlib.Path({str(ready)!r}).touch()\n"
            "time.sleep(60)\n"
        )
        meter_script.chmod(0o755)
        fixture = self.root / "business.json"
        atomic_json(fixture, scenario())
        runner = Path(__file__).parent / "performance_baseline.py"
        process = subprocess.Popen(
            [
                sys.executable,
                "-B",
                str(runner),
                "collect",
                "--meter",
                str(meter_script),
                "--scenario-result",
                str(fixture),
                "--output",
                str(self.root / "cancelled"),
            ],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        try:
            deadline = time.monotonic() + 10
            while not ready.exists() and time.monotonic() < deadline:
                time.sleep(0.01)
            self.assertTrue(ready.exists())
            process.send_signal(signal.SIGTERM)
            stdout, stderr = process.communicate(timeout=10)
            self.assertEqual(process.returncode, 130, stderr)
            self.assertEqual(loads(stdout)["reason"], "collection cancelled")
            saved = loads(
                (self.root / "cancelled" / "collect.json").read_text()
            )
            self.assertEqual(saved["code"], 130)
            parent, child = map(int, pidfile.read_text().split())
            self.assert_stopped(parent)
            self.assert_stopped(child)
        finally:
            if process.poll() is None:
                process.kill()
                process.wait()

    @unittest.skipUnless(os.name == "posix", "process groups require POSIX")
    def test_timeout_cancels_descendant_and_reaps_direct_child(self):
        pidfile = self.root / "pids"
        script = self.root / "hang.py"
        script.write_text(
            "import os,pathlib,subprocess,sys,time\n"
            "child=subprocess.Popen([sys.executable,'-c','import time;"
            "time.sleep(60)'])\n"
            f"pathlib.Path({str(pidfile)!r}).write_text("
            "str(os.getpid())+' '+str(child.pid))\n"
            "time.sleep(60)\n"
        )
        start = time.monotonic()
        with redirect_stderr(io.StringIO()), self.assertRaises(Failure) as got:
            run_command([sys.executable, str(script)], self.root / "out", 3)
        self.assertEqual(got.exception.code, 6)
        self.assertLess(time.monotonic() - start, 8)
        parent, child = map(int, pidfile.read_text().split())
        with self.assertRaises(ProcessLookupError):
            os.kill(parent, 0)
        # An orphan can briefly remain as a zombie until PID 1 reaps it.
        child_state = Path(f"/proc/{child}/stat")
        if child_state.exists():
            self.assertEqual(child_state.read_text().split()[2], "Z")


if __name__ == "__main__":
    unittest.main()
