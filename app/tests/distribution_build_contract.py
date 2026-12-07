"""发行format2生成式合同：严格解析、Cargo绑定及跨平台产物路径。"""

import copy
import json
import os
import random
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest.mock import patch

APP = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(APP))
from distribution_build import (
    DistributionError,
    artifact_path,
    build,
    build_commands,
    load_specification,
    parse_specification,
    profile_directory,
    validate_metadata,
)
from distribution_freshness import BuildFreshness, dep_inputs
from release_inventory import assemble, library_name, read_json, verify


def generated(rng):
    token = str(rng.getrandbits(64))
    host = "host_" + token
    modules = [
        "module_" + token + "_" + str(i) for i in range(rng.randint(1, 5))
    ]
    targets = [{"package": host, "kind": "bin", "name": host}]
    targets += [
        {
            "package": "package_" + token + "_" + str(index),
            "kind": rng.choice(("lib", "example")),
            "name": name,
        }
        for index, name in enumerate(modules)
    ]
    specification = {
        "format": 2,
        "build_targets": targets,
        "binaries": [host],
        "modules": [
            {
                "name": name,
                "role": "role-" + str(i),
                "interface": {
                    "namespace": "generated",
                    "name": "component",
                    "major": 1,
                },
            }
            for i, name in enumerate(modules)
        ],
        "module_manifests": [],
        "resources": [],
        "documents": [],
        "generated": [],
    }
    packages = {}
    for target in targets:
        kind = target["kind"]
        packages.setdefault(target["package"], []).append(
            {
                "name": target["name"],
                "kind": ["cdylib" if kind == "lib" else kind],
                "crate_types": ["bin" if kind == "bin" else "cdylib"],
                "src_path": "/generated/" + target["name"] + ".rs",
            }
        )
    metadata = {
        "packages": [
            {"name": name, "targets": values}
            for name, values in packages.items()
        ]
    }
    return specification, metadata


class BuildSpecification(unittest.TestCase):
    def cases(self, count=64):
        rng = random.Random(20261203)
        for _ in range(count):
            yield generated(rng)

    def rejects(self, specification):
        with self.assertRaises(DistributionError):
            parse_specification(specification)

    def test_generated_roundtrip_targets_commands_and_metadata(self):
        for specification, metadata in self.cases():
            with self.subTest(specification=specification):
                self.assertEqual(
                    parse_specification(specification), specification
                )
                roots = validate_metadata(specification, metadata)
                self.assertEqual(
                    len(roots), len(specification["build_targets"])
                )
                for profile in ("dev", "release", "custom-2026"):
                    commands = build_commands(specification, profile, metadata)
                    self.assert_commands_exact(
                        specification, metadata, commands
                    )

    def assert_commands_exact(self, specification, metadata, commands):
        observed = []
        for command in commands:
            self.assertEqual(command[:2], ["cargo", "build"])
            self.assertNotIn("--all-targets", command)
            packages = {
                command[i + 1]
                for i, value in enumerate(command) if value == "-p"
            }
            kinds = {
                k for k in ("bin", "lib", "example") if "--" + k in command
            }
            self.assertEqual(len(kinds), 1)
            kind = kinds.pop()
            names = {
                command[i + 1] for i, value in enumerate(command)
                if value == "--" + kind and kind != "lib"
            }
            selected = {
                (p["name"], kind, t["name"])
                for p in metadata["packages"] if p["name"] in packages
                for t in p["targets"]
                if (kind in t["kind"]
                    or kind == "lib" and "cdylib" in t["kind"])
                and (kind == "lib" or t["name"] in names)
            }
            self.assertTrue(selected)
            observed.extend(selected)
        expected = [
            tuple(t[k] for k in ("package", "kind", "name"))
            for t in specification["build_targets"]
        ]
        self.assertCountEqual(observed, expected)

    def test_generated_selectors_include_unpublished_targets(self):
        rng = random.Random(20261207)
        for _ in range(128):
            kind = rng.choice(("bin", "example", "lib"))
            packages = []
            targets = []
            names = ["target_" + str(i) for i in range(rng.randint(2, 6))]
            for index in range(rng.randint(2, 6)):
                package = "package_" + str(index)
                count = 1 if kind == "lib" else rng.randint(1, len(names))
                available = rng.sample(names, count)
                chosen = rng.sample(available, rng.randint(1, len(available)))
                targets.extend(
                    {"package": package, "kind": kind, "name": name}
                    for name in chosen
                )
                packages.append({
                    "name": package,
                    "targets": [
                        {
                            "name": name,
                            "kind": [kind],
                            "crate_types": [
                                "bin" if kind == "bin" else "cdylib"
                            ],
                            "src_path": "/fixture/" + name,
                        }
                        for name in available
                    ],
                })
            specification = {"build_targets": targets}
            metadata = {"packages": packages}
            self.assert_commands_exact(
                specification, metadata,
                build_commands(specification, "dev", metadata),
            )

    def test_compatible_targets_share_one_command_per_kind(self):
        for specification, metadata in self.cases():
            commands = build_commands(specification, "dev", metadata)
            kinds = {t["kind"] for t in specification["build_targets"]}
            self.assertEqual(len(commands), len(kinds))

    def test_generated_unknown_fields_at_each_boundary(self):
        for specification, _ in self.cases():
            for path in (
                (),
                ("build_targets", 0),
                ("modules", 0),
                ("modules", 0, "interface"),
            ):
                candidate = copy.deepcopy(specification)
                current = candidate
                for segment in path:
                    current = current[segment]
                current["unknown_2026"] = None
                self.rejects(candidate)
            for key, value in (
                ("resources", {"source": "a", "destination": "b", "extra": 1}),
                ("module_manifests", {"path": "a", "module": "x", "extra": 1}),
            ):
                self.rejects({**specification, key: [value]})

    def test_generated_duplicates_missing_and_ambiguous_bindings(self):
        for specification, _ in self.cases():
            for key in ("build_targets", "binaries", "modules"):
                candidate = copy.deepcopy(specification)
                candidate[key].append(copy.deepcopy(candidate[key][0]))
                self.rejects(candidate)
            candidate = copy.deepcopy(specification)
            candidate["build_targets"].pop()
            self.rejects(candidate)
            candidate = copy.deepcopy(specification)
            target = dict(candidate["build_targets"][-1])
            target["package"] += "_other"
            candidate["build_targets"].append(target)
            self.rejects(candidate)
            candidate = copy.deepcopy(specification)
            target = candidate["build_targets"][-1]
            target["kind"] = "example" if target["kind"] == "lib" else "lib"
            candidate["build_targets"].append(
                {
                    **target,
                    "kind": (
                        "lib" if target["kind"] == "example" else "example"
                    ),
                }
            )
            self.rejects(candidate)

    def test_generated_crate_types_and_cargo_ambiguity(self):
        for specification, metadata in self.cases():
            mutations = []
            missing_package = copy.deepcopy(metadata)
            missing_package["packages"].pop()
            mutations.append(missing_package)
            duplicate_package = copy.deepcopy(metadata)
            duplicate_package["packages"].append(
                duplicate_package["packages"][0]
            )
            mutations.append(duplicate_package)
            for key, value in (("kind", ["test"]), ("crate_types", ["rlib"])):
                candidate = copy.deepcopy(metadata)
                candidate["packages"][-1]["targets"][-1][key] = value
                mutations.append(candidate)
            candidate = copy.deepcopy(metadata)
            candidate["packages"][-1]["targets"].append(
                copy.deepcopy(candidate["packages"][-1]["targets"][-1])
            )
            mutations.append(candidate)
            for invalid in mutations:
                with self.assertRaises(DistributionError):
                    validate_metadata(specification, invalid)

    def test_generated_invalid_types_and_kinds(self):
        specification, _ = next(self.cases())
        for value in (None, True, False, 1, "2", 2.0, [], {}):
            self.rejects({**specification, "format": value})
        for key in (
            "build_targets",
            "modules",
            "binaries",
            "resources",
            "module_manifests",
            "documents",
            "generated",
        ):
            for value in (None, False, {}, "array"):
                self.rejects({**specification, key: value})
        for kind in (None, True, 0, "cdylib", "test", "bench", "EXAMPLE", []):
            candidate = copy.deepcopy(specification)
            candidate["build_targets"][0]["kind"] = kind
            self.rejects(candidate)
        for value in (None, False, "", "../escape", "has space", "x/y", "x\\y"):
            candidate = copy.deepcopy(specification)
            candidate["build_targets"][0]["name"] = value
            self.rejects(candidate)
        self.rejects({**specification, "build_targets": []})
        self.rejects({**specification, "packages": ["old-format"]})

    def test_generated_duplicate_json_keys(self):
        with tempfile.TemporaryDirectory() as raw:
            path = Path(raw) / "distribution.json"
            for specification, _ in self.cases():
                text = json.dumps(specification)
                for key in ("format", "name", "package", "kind", "major"):
                    marker = json.dumps(key) + ":"
                    duplicate = text.replace(
                        marker, marker + "null," + marker, 1
                    )
                    path.write_text(duplicate)
                    with self.assertRaises(DistributionError):
                        read_json(path)
            for value in ("NaN", "Infinity", "-Infinity"):
                path.write_text('{"value":' + value + "}")
                with self.assertRaises(DistributionError):
                    read_json(path)

    def test_generated_resource_and_manifest_path_boundaries(self):
        for specification, _ in self.cases():
            name = specification["modules"][0]["name"]
            for path in (
                "../escape",
                "/escape",
                "C:/escape",
                "a:b",
                "a\\b",
                "a//b",
                "a/./b",
                "a/../b",
                "a/",
                "",
                "a\x00b",
            ):
                self.rejects(
                    {
                        **specification,
                        "resources": [{"source": path, "destination": "safe"}],
                    }
                )
                self.rejects(
                    {
                        **specification,
                        "resources": [{"source": "safe", "destination": path}],
                    }
                )
                self.rejects(
                    {
                        **specification,
                        "module_manifests": [{"path": path, "module": name}],
                    }
                )
                for key in ("documents", "generated"):
                    self.rejects({**specification, key: [path]})
            for key, item in (
                ("resources", {"source": "safe", "destination": "safe"}),
                ("module_manifests", {"path": "safe", "module": name}),
                ("documents", "safe"),
                ("generated", "safe"),
            ):
                self.rejects({**specification, key: [item, item]})
            self.rejects(
                {
                    **specification,
                    "module_manifests": [{"path": "safe", "module": "missing"}],
                }
            )

    def test_generated_platform_profile_paths_and_release_projection(self):
        rng = random.Random(12032026)
        for specification, _ in self.cases(20):
            with tempfile.TemporaryDirectory(prefix="magumu paths & ") as raw:
                root = Path(raw)
                custom = "profile-" + str(rng.getrandbits(32))
                for platform in ("linux", "darwin", "win32"):
                    with patch("sys.platform", platform):
                        artifacts = root / platform / profile_directory(custom)
                        for target in specification["build_targets"]:
                            path = artifact_path(
                                specification,
                                artifacts,
                                target["name"],
                                (target["kind"],),
                            )
                            expected = artifacts / (
                                "examples"
                                if target["kind"] == "example"
                                else ""
                            )
                            self.assertEqual(path.parent, expected)
                            path.parent.mkdir(parents=True, exist_ok=True)
                            path.write_bytes(rng.randbytes(32))
                            if target["kind"] == "example":
                                # 旧平铺库只作为诱饵，发行装配须选择examples。
                                (artifacts / path.name).write_bytes(
                                    rng.randbytes(17)
                                )
                        stage = root / (platform + "-stage")
                        stage.mkdir()
                        assemble(root, artifacts, root, stage, specification)
                        document = verify(stage)
                        self.assertEqual(document["format"], 1)
                        for actual, original in zip(
                            document["modules"], specification["modules"]
                        ):
                            self.assertEqual(
                                set(actual),
                                {"name", "role", "interface", "path"},
                            )
                            source = artifact_path(
                                specification,
                                artifacts,
                                original["name"],
                                ("lib", "example"),
                            )
                            self.assertEqual(
                                (stage / actual["path"]).read_bytes(),
                                source.read_bytes(),
                            )
                            self.assertEqual(
                                actual,
                                {
                                    **original,
                                    "path": "modules/"
                                    + library_name(original["name"]),
                                },
                            )
                self.assertEqual(profile_directory("dev"), "debug")
                self.assertEqual(profile_directory("release"), "release")
                for invalid in ("../escape", "x/y", "x\\y", "", ".", ".."):
                    with self.assertRaises(DistributionError):
                        profile_directory(invalid)

    def test_repository_inventory_has_only_official_targets(self):
        specification = load_specification(APP.parent)
        self.assertNotIn("packages", specification)
        examples = {
            t["name"]: t["package"]
            for t in specification["build_targets"]
            if t["kind"] == "example"
        }
        self.assertEqual(
            examples,
            {
                "magumu_mcp_module": "magumu_mcp",
                "magumu_vcs_module": "magumu_vcs_provider",
                "magumu_document_formats_module": "magumu_document_formats",
            },
        )
        self.assertFalse(
            any("dual" in t["name"] for t in specification["build_targets"])
        )


class FreshnessContract(unittest.TestCase):
    def local_packages(self, root, names=("a", "b")):
        packages = []
        for name in names:
            directory = root / name
            directory.mkdir(parents=True, exist_ok=True)
            manifest = directory / "Cargo.toml"
            manifest.write_text(name)
            source = directory / "main.rs"
            source.write_text(name)
            packages.append({
                "name": name, "source": None, "manifest_path": str(manifest),
                "targets": [{"name": name, "src_path": str(source)}],
            })
        return {"packages": packages}

    def test_package_content_change_selects_only_its_target_roots(self):
        with tempfile.TemporaryDirectory() as raw:
            root = Path(raw)
            metadata = self.local_packages(root)
            state = BuildFreshness(root, "debug", metadata)
            state.save()
            self.assertEqual(state.refresh_roots(), [])
            source = root / "a/main.rs"
            before = source.stat().st_mtime_ns
            source.write_text("edited with old mtime")
            os.utime(source, ns=(before, before))
            self.assertEqual(state.refresh_roots(), [source])
            self.assertEqual(state.snapshot()["format"], 3)
            (root / "a/new-input.txt").write_text("added")
            self.assertEqual(state.refresh_roots(), [source])
            source.unlink()
            self.assertEqual(state.refresh_roots(), [source])

    def test_shared_inputs_and_package_set_changes_select_all_roots(self):
        with tempfile.TemporaryDirectory() as raw:
            root = Path(raw)
            metadata = self.local_packages(root)
            state = BuildFreshness(root, "debug", metadata)
            expected = [root / name / "main.rs" for name in ("a", "b")]
            for relative in (
                "Cargo.toml", "Cargo.lock", ".cargo/config.toml",
                "rust-toolchain.toml", "unknown-include.txt", "a/Cargo.toml",
            ):
                state.save()
                path = root / relative
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text("changed shared input")
                self.assertEqual(state.refresh_roots(), expected, relative)
            state.save()
            expanded = copy.deepcopy(metadata)
            expanded["packages"] += self.local_packages(
                root, ("c",),
            )["packages"]
            added = BuildFreshness(root, "debug", expanded)
            self.assertEqual(
                added.refresh_roots(), [*expected, root / "c/main.rs"],
            )
            added.save()
            self.assertEqual(state.refresh_roots(), expected)

    def test_external_inputs_refresh_all_and_artifacts_refresh_owner(self):
        with tempfile.TemporaryDirectory() as raw:
            base = Path(raw)
            root = base / "workspace"
            metadata = self.local_packages(root)
            state = BuildFreshness(root, "debug", metadata)
            state.artifacts.mkdir(parents=True)
            included = base / "external.txt"
            included.write_text("original")
            (state.artifacts / "a.d").write_text(f"a: {included}\n")
            expected = [root / name / "main.rs" for name in ("a", "b")]
            state.save()
            included.write_text("changed")
            self.assertEqual(state.refresh_roots(), expected)
            state.save()
            (state.artifacts / "a").write_text("external Cargo output")
            self.assertEqual(state.refresh_roots(), [root / "a/main.rs"])
            state.save()
            other = base / "other"
            other_metadata = self.local_packages(other)
            other_metadata["target_directory"] = str(state.target)
            self.assertEqual(
                BuildFreshness(other, "debug", other_metadata).refresh_roots(),
                [other / name / "main.rs" for name in ("a", "b")],
            )
            for malformed in ("null", "[]", '{"format":1}', "broken"):
                state.marker.write_text(malformed)
                self.assertEqual(state.refresh_roots(), expected)

    def test_incremental_outputs_are_excluded_and_dep_inputs_deduplicated(self):
        with tempfile.TemporaryDirectory() as raw:
            root = Path(raw)
            metadata = self.local_packages(root)
            state = BuildFreshness(root, "debug", metadata)
            state.artifacts.mkdir(parents=True)
            source = root / "a/main.rs"
            for name in ("a.d", "a-0123456789abcdef.d"):
                (state.artifacts / name).write_text(
                    f"a: {source} {source}\n"
                )
            incremental = state.artifacts / "incremental"
            incremental.mkdir()
            (incremental / "cache.d").write_text("broken dep-info")
            state.save()
            (incremental / "cache.d").write_text("changed intermediate output")
            self.assertEqual(state.refresh_roots(), [])
            hashed = []

            def capture(inputs):
                hashed.extend(inputs)
                return "captured"

            with patch("distribution_freshness.content_digest", capture):
                state.snapshot()
            self.assertEqual(hashed.count(source), 1)
            self.assertNotIn(incremental / "cache.d", hashed)

    def test_generated_artifact_paths_refresh_only_their_owner(self):
        """生成包名与产物变体，逐项覆盖平台命名和Cargo目录布局。"""
        rng = random.Random(20261207)
        with tempfile.TemporaryDirectory() as raw:
            root = Path(raw)
            names = tuple("pkg-" + rng.randbytes(8).hex() for _ in range(3))
            metadata = self.local_packages(root, names)
            state = BuildFreshness(root, "debug", metadata)
            for package in metadata["packages"]:
                name = package["name"]
                normalized = name.replace("-", "_")
                token = rng.randbytes(8).hex()
                relatives = [
                    normalized, normalized + ".exe",
                    f"deps/{normalized}-{token}.d",
                    f"deps/lib{normalized}-{token}.rlib",
                    f"deps/lib{normalized}-{token}.rmeta",
                    f"examples/lib{normalized}-{token}.so",
                    f"examples/lib{normalized}.dylib",
                    f"examples/{normalized}.dll",
                    f".fingerprint/{name}-{token}/lib-{normalized}.json",
                    f"build/{name}-{token}/out/generated.rs",
                ]
                expected = [Path(package["targets"][0]["src_path"])]
                for relative in relatives:
                    with self.subTest(relative=relative):
                        state.save()
                        artifact = state.artifacts / relative
                        artifact.parent.mkdir(parents=True, exist_ok=True)
                        if artifact.suffix == ".d":
                            artifact.write_text(f"{normalized}: \n")
                        else:
                            artifact.write_bytes(rng.randbytes(32))
                        self.assertEqual(state.refresh_roots(), expected)
                        state.save()
                        artifact.unlink()
                        self.assertEqual(state.refresh_roots(), expected)
            state.save()
            external = state.artifacts / "deps" / (
                "libexternal_" + rng.randbytes(8).hex() + ".rlib"
            )
            external.write_bytes(rng.randbytes(32))
            self.assertEqual(state.refresh_roots(), [])
            external.unlink()
            self.assertEqual(state.refresh_roots(), [])
            old = state.previous_snapshot()
            old["format"] = 2
            state.marker.write_text(json.dumps(old))
            self.assertEqual(
                state.refresh_roots(),
                sorted(Path(p["targets"][0]["src_path"])
                       for p in metadata["packages"]),
            )

    def test_cached_and_generated_inputs_use_cargo_identity_and_stat(self):
        with tempfile.TemporaryDirectory() as raw:
            base = Path(raw)
            root = base / "workspace"
            root.mkdir()
            target = base / "target"
            artifacts = target / "debug"
            artifacts.mkdir(parents=True)
            cargo_home = base / "cargo-home"
            paths = [
                root / "main.rs",
                base / "local-path-package/input.rs",
                base / "external-include.txt",
                cargo_home / "registry/src/dependency/src/lib.rs",
                cargo_home / "git/checkouts/dependency/src/lib.rs",
                artifacts / "build/host-0123456789abcdef/out/generated.rs",
            ]
            for path in paths:
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(os.urandom(16))
            (artifacts / "host.d").write_text("host: inputs\n")
            metadata = {
                "target_directory": str(target),
                "packages": [{
                    "name": "host",
                    "source": None,
                    "manifest_path": str(paths[1].parent / "Cargo.toml"),
                    "targets": [{"name": "host"}],
                }],
            }
            with (
                patch.dict(os.environ, {"CARGO_HOME": str(cargo_home)}),
                patch("distribution_freshness.dep_inputs", return_value=paths),
            ):
                state = BuildFreshness(root, "debug", metadata)
                hashed = []

                def capture(inputs):
                    hashed.extend(inputs)
                    return "captured"

                with patch("distribution_freshness.content_digest", capture):
                    snapshot = state.snapshot()
                self.assertEqual(set(hashed), set(paths[:3]))
                self.assertIn(
                    "build/host-0123456789abcdef/out/generated.rs",
                    [entry[0] for entries in snapshot["artifacts"].values()
                     for entry in entries],
                )

    def test_shared_profile_lock_excludes_another_process(self):
        program = """
import sys
from pathlib import Path
sys.path.insert(0, sys.argv[1])
from distribution_freshness import BuildFreshness
root = Path(sys.argv[2])
state = BuildFreshness(root, 'debug', {'packages': []})
print('attempting', flush=True)
with state.lock():
    (root / 'acquired').write_text((root / 'committed').read_text())
"""
        with tempfile.TemporaryDirectory() as raw:
            root = Path(raw)
            state = BuildFreshness(root, "debug", {"packages": []})
            process = None
            try:
                with state.lock():
                    process = subprocess.Popen(
                        [sys.executable, "-c", program, str(APP), str(root)],
                        stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                        text=True,
                    )
                    self.assertEqual(process.stdout.readline(), "attempting\n")
                    time.sleep(0.2)
                    self.assertFalse((root / "acquired").exists())
                    self.assertIsNone(process.poll())
                    release = BuildFreshness(root, "release", {"packages": []})
                    with release.lock():
                        (root / "committed").write_text("complete")
                _, error = process.communicate(timeout=10)
                self.assertEqual(process.returncode, 0, error)
                self.assertEqual((root / "acquired").read_text(), "complete")
            finally:
                if process is not None and process.poll() is None:
                    process.kill()
                    process.communicate()

    def test_content_artifacts_worktree_and_external_inputs(self):
        rng = random.Random(20261207)
        with tempfile.TemporaryDirectory() as raw:
            base = Path(raw)
            root = base / "workspace"
            root.mkdir()
            source = root / "main.rs"
            source.write_bytes(rng.randbytes(20))
            target = base / "shared"
            artifacts = target / "debug"
            artifacts.mkdir(parents=True)
            output = artifacts / "host"
            output.write_bytes(rng.randbytes(20))
            included = base / "external input # $.txt"
            included.write_bytes(rng.randbytes(20))
            escaped = (
                str(included).replace(" ", "\\ ")
                .replace("#", "\\#").replace("$", "$$")
            )
            depfile = artifacts / "host.d"
            depfile.write_text("host: " + escaped + "\n")
            self.assertEqual(dep_inputs(depfile), [included])
            metadata = {
                "packages": [{
                    "name": "host", "source": None,
                    "manifest_path": str(root / "Cargo.toml"),
                    "targets": [{"name": "host"}],
                }],
                "target_directory": str(target),
            }
            state = BuildFreshness(root, "debug", metadata)
            self.assertFalse(state.matches())
            state.save()
            self.assertTrue(state.matches())
            before = source.stat().st_mtime_ns
            source.write_bytes(rng.randbytes(20))
            os.utime(source, ns=(before, before))
            self.assertFalse(state.matches())
            state.save()
            included.write_bytes(rng.randbytes(20))
            self.assertFalse(state.matches())
            state.save()
            before = output.stat().st_mtime_ns
            output.write_bytes(rng.randbytes(20))
            os.utime(output, ns=(before, before))
            self.assertFalse(state.matches())
            state.save()
            timings = artifacts / "timings"
            timings.mkdir()
            (timings / "report.html").write_text("observer")
            self.assertTrue(state.matches())
            other = base / "other"
            other.mkdir()
            self.assertFalse(BuildFreshness(other, "debug", metadata).matches())

    def test_build_no_change_failure_and_unknown_module(self):
        specification, metadata = generated(random.Random(20261207))
        with tempfile.TemporaryDirectory() as raw:
            root = Path(raw)
            for package in metadata["packages"]:
                directory = root / package["name"]
                directory.mkdir()
                manifest = directory / "Cargo.toml"
                manifest.write_text(package["name"])
                package["manifest_path"] = str(manifest)
                for target in package["targets"]:
                    source = directory / (target["name"] + ".rs")
                    source.write_text(target["name"])
                    target["src_path"] = str(source)
            with (
                patch(
                    "distribution_build.load_specification",
                    return_value=specification,
                ),
                patch(
                    "distribution_build.cargo_metadata", return_value=metadata,
                ),
                patch("distribution_build.subprocess.run") as run,
                patch.object(Path, "touch") as touch,
            ):
                build(root, "dev")
                self.assertTrue(touch.called)
                touch.reset_mock()
                build(root, "dev")
                touch.assert_not_called()
                run.reset_mock()
                with self.assertRaisesRegex(DistributionError, "未知模块"):
                    build(root, "dev", module_names=["unknown"])
                run.assert_not_called()
                touch.assert_not_called()
                build(root, "dev", module_names=[])
                (root / "modified.rs").write_text("new input")
                marker = root / "target/.magumu-build-debug.json"
                previous = marker.read_bytes()
                run.side_effect = [None] * (
                    len(build_commands(specification, "dev", metadata)) - 1
                ) + [subprocess.CalledProcessError(17, ["cargo"])]
                with self.assertRaises(subprocess.CalledProcessError):
                    build(root, "dev")
                self.assertEqual(marker.read_bytes(), previous)


if __name__ == "__main__":
    unittest.main()
