"""验证80字符边界、Unicode、换行和扫描范围。"""

import subprocess
import tempfile
import unittest
from pathlib import Path

from check_line_length import inspect_file, scan


class LineLengthTests(unittest.TestCase):
    """所有输入位于临时目录，Git范围测试不接触用户仓库或忽略设置。"""

    def test_boundary_unicode_and_crlf(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "source.txt"
            path.write_bytes(("a" * 80 + "\r\n" + "中" * 81 + "\n").encode())
            findings, reason = inspect_file(path, 80)
            self.assertIsNone(reason)
            self.assertEqual(findings, [{"line": 2, "length": 81}])

    def test_binary_and_non_utf8_are_explicitly_skipped(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "data"
            for data, reason in [(b"a\0b", "binary"), (b"\xff", "non-utf8")]:
                path.write_bytes(data)
                self.assertEqual(inspect_file(path, 80), ([], reason))

    def test_jj_scope_includes_untracked_but_not_ignored_files(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            subprocess.run(["jj", "git", "init", "--no-colocate"], cwd=root, check=True)
            (root / ".gitignore").write_text("target/\n")
            (root / "source.rs").write_text("a" * 81 + "\n")
            (root / "target").mkdir()
            (root / "target" / "ignored.txt").write_text("a" * 1000)
            report = scan(root, 80)
            self.assertEqual(report["affected_files"], 1)
            self.assertEqual(report["files"][0]["path"], "source.rs")

    def test_git_scope_includes_untracked_but_not_ignored_files(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            subprocess.run(["git", "init", "-q", str(root)], check=True)
            (root / ".gitignore").write_text("target/\n")
            (root / "source.rs").write_text("a" * 81 + "\n")
            (root / "target").mkdir()
            (root / "target" / "ignored.txt").write_text("a" * 1000)
            report = scan(root, 80)
            self.assertEqual(report["affected_files"], 1)
            self.assertEqual(report["long_lines"], 1)
            self.assertEqual(report["files"][0]["path"], "source.rs")


if __name__ == "__main__":
    unittest.main()
