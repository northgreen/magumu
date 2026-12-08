"""dev-run纯Python生成式选择与临时装配合同，避免触碰共享构建产物。"""

import argparse
import importlib.machinery
import importlib.util
import json
import os
import random
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import dev_run_lock_contract

APP = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(APP))
from distribution_build import artifact_path, parse_specification
from release_inventory import verify

LOADER = importlib.machinery.SourceFileLoader(
    "magumu_dev_run", str(APP.parents[1] / "scripts/dev-run")
)
SPEC = importlib.util.spec_from_loader(LOADER.name, LOADER)
DEV_RUN = importlib.util.module_from_spec(SPEC)
LOADER.exec_module(DEV_RUN)


class DevelopmentAssembly(unittest.TestCase):
    def test_generated_selection_and_temporary_lifecycle(self):
        rng = random.Random(20261203)
        original = DEV_RUN.inventory.load_specification(APP.parents[1])
        for index in range(12):
            distribution = dict(
                original,
                resources=[],
                module_manifests=[],
                documents=[],
                generated=[],
            )
            chosen = rng.sample(
                distribution["modules"],
                rng.randrange(len(distribution["modules"]) + 1),
            )
            requested = [rng.choice((m["name"], m["role"])) for m in chosen]
            metadata = {"packages": []}
            for target in distribution["build_targets"]:
                metadata["packages"].append(
                    {
                        "name": target["package"],
                        "targets": [
                            {
                                "name": target["name"],
                                "kind": [
                                    "cdylib"
                                    if target["kind"] == "lib"
                                    else target["kind"]
                                ],
                                "crate_types": [
                                    "bin"
                                    if target["kind"] == "bin"
                                    else "cdylib"
                                ],
                                "src_path": "/fixture/"
                                + target["name"]
                                + ".rs",
                            }
                        ],
                    }
                )
            options = argparse.Namespace(component=requested, all=False)
            selected = DEV_RUN.selection(options, distribution)
            parse_specification(selected)
            self.assertEqual(
                {m["name"] for m in selected["modules"]},
                {m["name"] for m in chosen},
            )
            with tempfile.TemporaryDirectory(prefix="magumu dev & ") as raw:
                root = Path(raw)
                (root / "packages/app").mkdir(parents=True)
                (root / "packages/app/distribution.json").write_text(
                    json.dumps(distribution)
                )
                profile = "custom-" + str(rng.getrandbits(32))
                target = root / "target"
                artifacts = target / profile
                for item in selected["build_targets"]:
                    path = artifact_path(
                        selected, artifacts, item["name"], (item["kind"],)
                    )
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_bytes(rng.randbytes(32))
                observed = []

                def run(
                    stage,
                    arguments,
                    observed=observed,
                    chosen=chosen,
                    index=index,
                ):
                    observed.append(stage)
                    self.assertEqual(arguments, ["--memory", "literal & argv"])
                    self.assertEqual(len(verify(stage)["modules"]), len(chosen))
                    return index % 3

                def assemble(
                    options,
                    target,
                    stage,
                    distribution=distribution,
                    selected=selected,
                ):
                    DEV_RUN.assemble_stage(
                        options, distribution, selected, target, stage
                    )

                argv = ["dev-run", "--no-build", "--profile", profile]
                for name in requested:
                    argv += ["--component", name]
                argv += ["--", "--memory", "literal & argv"]
                with (
                    patch.object(DEV_RUN, "ROOT", root),
                    patch.object(
                        DEV_RUN.inventory,
                        "cargo_metadata",
                        return_value=metadata,
                    ),
                    patch.object(DEV_RUN, "run", side_effect=run),
                    patch.object(
                        DEV_RUN, "assemble", side_effect=assemble
                    ),
                    patch.object(
                        DEV_RUN.subprocess,
                        "check_output",
                        return_value=str(root / ".git") + "\n",
                    ),
                    patch.object(DEV_RUN.subprocess, "run") as spawn,
                    patch.dict(os.environ, {"CARGO_TARGET_DIR": str(target)}),
                    patch.object(sys, "argv", argv),
                ):
                    self.assertEqual(DEV_RUN.main(), index % 3)
                    spawn.assert_not_called()
                self.assertEqual(len(observed), 1)
                self.assertFalse(observed[0].exists())

    def test_unknown_and_ambiguous_component_selection(self):
        distribution = DEV_RUN.inventory.load_specification(APP.parents[1])
        options = argparse.Namespace(component=["missing"], all=False)
        with self.assertRaisesRegex(ValueError, "未知组件"):
            DEV_RUN.selection(options, distribution)
        distribution["modules"][1]["role"] = distribution["modules"][0]["role"]
        options.component = [distribution["modules"][0]["role"]]
        with self.assertRaisesRegex(ValueError, "歧义"):
            DEV_RUN.selection(options, distribution)


def load_tests(loader, suite, _pattern):
    suite.addTests(
        loader.loadTestsFromTestCase(dev_run_lock_contract.DevelopmentAssembly)
    )
    return suite


if __name__ == "__main__":
    unittest.main()
