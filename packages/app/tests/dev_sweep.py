"""开发维护的临时fixture；所有Cargo与删除调用均由替身处理。"""

import json
import multiprocessing
import os
import random
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from distribution_build import DistributionError, build, unified_command
from distribution_freshness import BuildFreshness
from distribution_build_contract import generated
import dev_maintenance as maintenance


def contend(root, metadata, started, acquired):
    """独立进程观察共享profile锁。"""
    started.set()
    with BuildFreshness(root, "debug", metadata).lock():
        acquired.set()


class DevelopmentBuild(unittest.TestCase):
    def fixture(self):
        temporary = tempfile.TemporaryDirectory(prefix="magumu-maintenance-")
        self.addCleanup(temporary.cleanup)
        root = Path(temporary.name)
        specification, metadata = generated(random.Random(root.name))
        metadata["target_directory"] = str(root / "artifacts")
        for package in metadata["packages"]:
            package["manifest_path"] = str(
                root / "packages" / package["name"] / "Cargo.toml"
            )
        (root / "packages/app").mkdir(parents=True)
        (root / "packages/app/distribution.json").write_text(
            json.dumps(specification), encoding="utf-8"
        )
        return root, specification, metadata

    def test_generated_unified_packages_and_selectors(self):
        rng = random.Random(20261208)
        for _ in range(64):
            specification, metadata = generated(rng)
            command = unified_command(specification, "dev", metadata)
            targets = specification["build_targets"]
            packages = [command[i + 1] for i, value in enumerate(command)
                        if value == "-p"]
            self.assertCountEqual(packages, {t["package"] for t in targets})
            for target in targets:
                selector = "--" + target["kind"]
                self.assertIn(selector, command)
                if target["kind"] != "lib":
                    self.assertIn(target["name"], command)
            self.assertNotIn("--workspace", command)
            self.assertNotIn("--all-targets", command)

    def test_locked_build_reuses_owner_and_rejects_unheld_owner(self):
        root, _, metadata = self.fixture()
        owner = BuildFreshness(root, "debug", metadata)
        with patch("distribution_build.cargo_metadata", return_value=metadata):
            with self.assertRaises(DistributionError):
                build(root, "dev", locked=owner, unified=True)
            with owner.lock(), patch.object(owner, "refresh_roots",
                                           return_value=[]), \
                    patch.object(owner, "save") as save, \
                    patch("distribution_build.subprocess.run") as run:
                build(root, "dev", locked=owner, unified=True)
                self.assertEqual(run.call_count, 1)
                save.assert_called_once()
                with self.assertRaises(DistributionError):
                    build(root, "release", locked=owner, unified=True)
                with self.assertRaises(RuntimeError):
                    with owner.lock():
                        self.fail("嵌套锁须快速失败")
        self.assertFalse(owner.lock_held)

    def test_failed_build_releases_lock_and_keeps_marker(self):
        root, _, metadata = self.fixture()
        owner = BuildFreshness(root, "debug", metadata)
        with owner.lock():
            owner.marker.write_bytes(os.urandom(20))
            original = owner.marker.read_bytes()
        with patch("distribution_build.cargo_metadata",
                   return_value=metadata), \
                patch.object(BuildFreshness, "refresh_roots",
                             return_value=[]), \
                patch("distribution_build.subprocess.run",
                      side_effect=subprocess.CalledProcessError(1, "cargo")):
            with self.assertRaises(subprocess.CalledProcessError):
                build(root, "dev", unified=True)
        self.assertEqual(owner.marker.read_bytes(), original)
        with owner.lock():
            self.assertTrue(owner.lock_held)

    def test_profile_lock_serializes_processes(self):
        root, _, metadata = self.fixture()
        context = multiprocessing.get_context("spawn")
        started, acquired = context.Event(), context.Event()
        process = context.Process(target=contend, args=(
            root, metadata, started, acquired,
        ))
        try:
            with BuildFreshness(root, "debug", metadata).lock():
                process.start()
                self.assertTrue(started.wait(10))
                self.assertFalse(acquired.wait(0.2))
            self.assertTrue(acquired.wait(10))
            process.join(10)
            self.assertEqual(process.exitcode, 0)
        finally:
            if process.is_alive():
                process.terminate()
                process.join()


class Maintenance(unittest.TestCase):
    fixture = DevelopmentBuild.fixture

    def test_cli_aliases_and_missing_tool(self):
        for command in ("dev", "sweep"):
            for option in ("--dry-run", "--preview"):
                self.assertTrue(
                    maintenance.arguments([command, option]).dry_run
                )
        with patch("dev_maintenance.shutil.which", return_value=None):
            with self.assertRaisesRegex(DistributionError, "缺少工具"):
                maintenance.maintain(Path(tempfile.gettempdir()))

    def test_installed_version_spellings(self):
        for prefix in ("cargo-sweep", "cargo-sweep-sweep"):
            with patch.object(maintenance.shutil, "which",
                              return_value="fake-sweep"), \
                    patch.object(maintenance.subprocess, "check_output",
                                 return_value=prefix + " 0.8.0\n"):
                self.assertEqual(maintenance.check_tools(), "fake-sweep")

    def batch(self, dry_run=False, failure=None):
        root, _, metadata = self.fixture()
        owner = BuildFreshness(root, "debug", metadata)
        events = []

        def sweep(tool, view, debug, options):
            self.assertTrue(owner.lock_held)
            self.assertEqual(debug, owner.target / "debug")
            events.append(tuple(options))

        def compile(*args, **kwargs):
            self.assertTrue(owner.lock_held)
            self.assertIs(kwargs["locked"], owner)
            self.assertTrue(kwargs["unified"])
            events.append("build")
            if failure:
                raise failure
            return []

        release = owner.target / "release" / root.name
        release.parent.mkdir(parents=True)
        release.write_bytes(os.urandom(37))
        original = release.read_bytes()
        with owner.lock(), \
                patch.object(maintenance, "check_debug_paths"), \
                patch.object(maintenance, "sweep_command", side_effect=sweep), \
                patch.object(maintenance, "build_distribution",
                             side_effect=compile), \
                patch.object(maintenance, "check_artifacts"):
            if failure:
                with self.assertRaises(type(failure)):
                    maintenance.maintenance_batch(
                        root, owner, "fake-sweep", root, dry_run
                    )
            else:
                maintenance.maintenance_batch(
                    root, owner, "fake-sweep", root, dry_run
                )
        self.assertEqual(release.read_bytes(), original)
        return events

    def test_sequence_release_preserved_and_preview(self):
        self.assertEqual(self.batch(), [
            ("--stamp",), "build", ("--file", "--dry-run"),
            ("--file",), "build",
        ])
        self.assertEqual(self.batch(dry_run=True), [
            ("--stamp",), "build", ("--file", "--dry-run"),
        ])

    def test_build_failure_never_previews_or_deletes(self):
        self.assertEqual(self.batch(failure=DistributionError("fixture")), [
            ("--stamp",), "build",
        ])

    def test_sweep_environment_targets_debug_only(self):
        root, _, metadata = self.fixture()
        debug = Path(metadata["target_directory"]) / "debug"
        result = subprocess.CompletedProcess([], 0, stdout="[INFO] fixture\n")
        with patch.object(maintenance.subprocess, "run",
                          return_value=result) as run:
            maintenance.sweep_command("fake", root, debug, ["--file"])
        self.assertEqual(run.call_args.kwargs["env"]["CARGO_TARGET_DIR"],
                         str(debug))
        self.assertEqual(run.call_args.args[0], [
            "fake", "sweep", "--file", str(root),
        ])

    def test_logged_sweep_failure_raises_even_with_zero_exit(self):
        root, _, _ = self.fixture()
        result = subprocess.CompletedProcess([], 0, stdout="[ERROR] fixture\n")
        with patch.object(maintenance.subprocess, "run", return_value=result):
            with self.assertRaises(DistributionError):
                maintenance.sweep_command("fake", root, root, ["--dry-run"])

    def test_fresh_artifact_protection_keeps_mtime(self):
        root, _, _ = self.fixture()
        debug = root / "debug"
        package = "fixture_" + str(random.getrandbits(32))
        fingerprint = debug / ".fingerprint" / (package + "-0123456789abcdef")
        fingerprint.mkdir(parents=True)
        path = fingerprint / "lib-fixture"
        path.write_bytes(os.urandom(24))
        original = path.stat().st_mtime_ns
        os.utime(path, ns=(0, original))
        maintenance.protect_artifacts(debug, [{
            "package_id": package, "fresh": True,
            "filenames": [str(debug / ("lib" + package
                                       + "-0123456789abcdef.rmeta"))],
        }], {"packages": [{"id": package, "name": package}]})
        self.assertGreater(path.stat().st_atime_ns, 0)
        self.assertEqual(path.stat().st_mtime_ns, original)

    @unittest.skipUnless(hasattr(os, "symlink"), "需要符号链接")
    def test_symlink_debug_is_rejected_before_mutation(self):
        root, _, _ = self.fixture()
        release = root / "release"
        release.mkdir()
        debug = root / "debug"
        try:
            debug.symlink_to(release, target_is_directory=True)
        except OSError as error:
            self.skipTest(str(error))
        with self.assertRaises(DistributionError):
            maintenance.check_debug_paths(debug)
        self.assertEqual(list(release.iterdir()), [])


if __name__ == "__main__":
    unittest.main()
