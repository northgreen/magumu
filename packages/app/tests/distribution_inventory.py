"""发布清单严格解析的隔离单元回归。"""

import json
import os
import sys
import tempfile
import unittest
from pathlib import Path

APP = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(APP))
from release_inventory import DistributionError, read_json, verify, write_manifest


class Inventory(unittest.TestCase):
    """文字文件只验证数据合同；真实二进制行为另由 local_install 验收。"""

    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="magumu inventory ")
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        (self.root / "modules").mkdir()
        (self.root / "modules/fixture.so").write_bytes(b"fixture-data")
        write_manifest(
            self.root,
            [
                {
                    "name": "fixture",
                    "role": "test",
                    "path": "modules/fixture.so",
                    "interface": {"namespace": "test", "name": "fixture", "major": 1},
                }
            ],
        )

    def document(self):
        return read_json(self.root / "release-manifest.json")

    def write(self, document):
        (self.root / "release-manifest.json").write_text(json.dumps(document))

    def test_strict_version_types_and_unknown_fields(self):
        original = self.document()
        for version in (True, False, 0, 2, 1.0, "1", None):
            with self.subTest(version=version):
                self.write({**original, "format": version})
                with self.assertRaises(DistributionError):
                    verify(self.root)
        self.write({**original, "extension": {}})
        with self.assertRaises(DistributionError):
            verify(self.root)

    def test_duplicate_json_keys_are_rejected(self):
        (self.root / "release-manifest.json").write_text(
            '{"format":1,"format":1,"files":{},"modules":[]}'
        )
        with self.assertRaisesRegex(DistributionError, "重复"):
            verify(self.root)

    def test_changed_bytes_permission_and_extra_directory_are_rejected(self):
        artifact = self.root / "modules/fixture.so"
        original = artifact.read_bytes()
        artifact.write_bytes(b"changed-data")
        with self.assertRaises(DistributionError):
            verify(self.root)
        artifact.write_bytes(original)
        if os.name == "posix":
            mode = artifact.stat().st_mode & 0o777
            artifact.chmod(mode ^ 0o100)
            with self.assertRaises(DistributionError):
                verify(self.root)
            artifact.chmod(mode)
        (self.root / "unowned-empty-directory").mkdir()
        with self.assertRaisesRegex(DistributionError, "清单外目录"):
            verify(self.root)

    def test_module_duplicate_identity_and_missing_artifact_are_rejected(self):
        original = self.document()
        module = original["modules"][0]
        self.write({**original, "modules": [module, module]})
        with self.assertRaises(DistributionError):
            verify(self.root)
        self.write({**original, "modules": [{**module, "path": "modules/missing.so"}]})
        with self.assertRaises(DistributionError):
            verify(self.root)


if __name__ == "__main__":
    unittest.main()
