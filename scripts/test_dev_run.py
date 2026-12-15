"""Verify that independent JJ checkouts share the original Cargo target."""

from pathlib import Path
import os
import runpy
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import patch


class SharedTargetTests(unittest.TestCase):
    @unittest.skipUnless(
        shutil.which("jj") and shutil.which("git"), "JJ and Git required"
    )
    def test_independent_jj_workspace_resolves_colocated_target(self):
        script = Path(__file__).with_name("dev-run")
        shared_target = runpy.run_path(str(script))["shared_target"]
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder) / "root"
            root.mkdir()
            workspace = root.with_name("secondary")
            subprocess.run(["jj", "git", "init", "--colocate"], cwd=root, check=True)
            subprocess.run(
                ["jj", "workspace", "add", "--no-colocate", str(workspace)],
                cwd=root,
                check=True,
            )
            self.assertFalse((workspace / ".git").exists())
            target = root / "target"
            with patch.dict(shared_target.__globals__, {"ROOT": workspace}):
                with patch.dict(os.environ, {"CARGO_TARGET_DIR": str(target)}):
                    self.assertEqual(shared_target(), target)
                with patch.dict(
                    os.environ,
                    {
                        "CARGO_TARGET_DIR": str(workspace / "target"),
                    },
                ):
                    with self.assertRaisesRegex(ValueError, "唯一共享 target"):
                        shared_target()
