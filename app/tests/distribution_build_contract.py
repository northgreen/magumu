"""发行format2生成式合同：严格解析、Cargo绑定及跨平台产物路径。"""

import copy
import json
import random
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

APP = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(APP))
from distribution_build import (
    DistributionError,
    artifact_path,
    build_commands,
    load_specification,
    parse_specification,
    profile_directory,
    validate_metadata,
)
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
            "package": "package_" + token,
            "kind": rng.choice(("lib", "example")),
            "name": name,
        }
        for name in modules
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
                    commands = build_commands(specification, profile)
                    for command, target in zip(
                        commands, specification["build_targets"]
                    ):
                        self.assertEqual(
                            command[:6],
                            [
                                "cargo",
                                "build",
                                "--profile",
                                profile,
                                "-p",
                                target["package"],
                            ],
                        )
                        expected = (
                            ["--lib"]
                            if target["kind"] == "lib"
                            else ["--" + target["kind"], target["name"]]
                        )
                        self.assertEqual(command[6:], expected)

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


if __name__ == "__main__":
    unittest.main()
