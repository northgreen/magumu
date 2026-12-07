"""自动压缩的大载荷保持单页原文，小文件测量基线保持独立。"""

import random
import unittest
from uuid import uuid4

from performance_provider import read_probe_text


class ReadPayloadTest(unittest.TestCase):
    def test_generated_sizes_preserve_page_and_identity(self):
        rng = random.Random(20261204)
        for _ in range(200):
            marker = "FS_READ_PROBE_OUTPUT_" + uuid4().hex
            size = rng.randrange(257, 65537)
            text = read_probe_text(marker, size)
            self.assertEqual(len(text), min(size, 6000))
            self.assertTrue(text.startswith(marker + "\n"))
            self.assertLessEqual(len(text.splitlines()), 200)
            self.assertEqual(len(text.encode()), len(text))

    def test_incident_large_payload_is_distinct_from_small_baseline(self):
        marker = "FS_READ_PROBE_OUTPUT_" + uuid4().hex
        small = read_probe_text(marker, 256)
        self.assertEqual(
            small, marker + "\n" + "isolated small file 2026-12-02\n" * 8
        )
        large = read_probe_text(marker, 25600)
        self.assertEqual(len(large), 6000)
        self.assertGreater(len(large), len(small) * 16)
        self.assertNotEqual(
            large, read_probe_text("FS_READ_PROBE_OUTPUT_" + uuid4().hex, 25600)
        )


if __name__ == "__main__":
    unittest.main()
