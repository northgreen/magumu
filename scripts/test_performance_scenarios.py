"""真实性能业务生产器的统计、身份及原子结果验证。"""

import importlib.util
import json
import random
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace

MODULE = Path(__file__).with_name("performance_scenarios.py")
SPEC = importlib.util.spec_from_file_location("scenario_producer", MODULE)
producer = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(producer)


class ScenarioContractTests(unittest.TestCase):
    """统计合同独立于机器速度，覆盖随机样本和身份错配。"""

    def test_nearest_rank_metrics_preserve_original_series(self):
        rng = random.Random(20261212)
        for _ in range(40):
            values = [rng.randrange(1, 10**9) for _ in range(100)]
            metrics = producer.summarize("input", values, 50_000_000)
            expected = sorted(values)
            for metric, index in zip(metrics, (49, 94, 98, 99)):
                self.assertEqual(metric["value"], expected[index])
                self.assertEqual(metric["sample_key"], "input")
                self.assertEqual(metric["sample_count"], len(values))
            self.assertEqual(metrics[1]["absolute_limit_ns"], 50_000_000)
            self.assertNotIn("absolute_limit_ns", metrics[0])

    def test_visible_text_requires_correct_editor_and_full_draft(self):
        rng = random.Random(2026)
        for _ in range(40):
            text = "".join(rng.choice("abcxyz") for _ in range(12))
            row = {
                i: SimpleNamespace(data=char)
                for i, char in enumerate(text.ljust(40))
            }
            screen = SimpleNamespace(
                buffer={0: row},
                columns=40,
                cursor=SimpleNamespace(y=0, x=len(text)),
            )
            terminal = SimpleNamespace(
                screen=screen,
                visible=lambda: "body\n [edit] Alice local/test",
            )
            self.assertTrue(producer.draft_visible(terminal, "Alice", text))
            self.assertFalse(producer.draft_visible(terminal, "Bob", text))
            self.assertFalse(
                producer.draft_visible(terminal, "Alice", text[:-1])
            )

    def test_atomic_output_replaces_complete_document(self):
        with tempfile.TemporaryDirectory() as root:
            path = Path(root) / "result.json"
            producer.atomic_json(path, {"status": "error"})
            producer.atomic_json(path, {"status": "pass", "samples": [1, 2]})
            self.assertEqual(json.loads(path.read_text())["status"], "pass")
            self.assertEqual(list(Path(root).iterdir()), [path])
            with self.assertRaises(ValueError):
                producer.atomic_json(path, {"invalid": float("nan")})
            self.assertEqual(json.loads(path.read_text())["status"], "pass")
            self.assertEqual(list(Path(root).iterdir()), [path])


if __name__ == "__main__":
    unittest.main()
