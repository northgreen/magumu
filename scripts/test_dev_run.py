"""Verify that independent JJ checkouts use their own Cargo target."""

from pathlib import Path
import os
import runpy
import shutil
import subprocess
import tempfile
import unittest
from unittest.mock import patch


class BuildTargetTests(unittest.TestCase):
    @unittest.skipUnless(
        shutil.which("jj") and shutil.which("git"), "JJ and Git required"
    )
    def test_independent_jj_workspace_uses_local_target(self):
        script = Path(__file__).with_name("dev-run")
        build_target = runpy.run_path(str(script))["build_target"]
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
            with patch.dict(build_target.__globals__, {"ROOT": workspace}):
                with patch.dict(os.environ):
                    os.environ.pop("CARGO_TARGET_DIR", None)
                    self.assertEqual(build_target(), workspace / "target")
                with patch.dict(os.environ, {"CARGO_TARGET_DIR": "isolated"}):
                    self.assertEqual(build_target(), workspace / "isolated")
                target = root / "explicit"
                with patch.dict(os.environ, {"CARGO_TARGET_DIR": str(target)}):
                    self.assertEqual(build_target(), target)
