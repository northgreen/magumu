"""自动摘要来源包装与原供应器响应的生成式对应验证。"""

import copy
import random
import unittest

from performance_analysis import validate_summary


class AutomaticSummaryTest(unittest.TestCase):
    def test_generated_automatic_summary_identity(self):
        rng = random.Random(20261204)
        for _ in range(500):
            session = rng.randrange(1, 100000)
            revision = rng.randrange(1, 100000)
            digest = rng.getrandbits(64)
            marker = f"自动摘要_{rng.getrandbits(128):032x}"
            source = {"role": "tool", "content": "原始工具输出_" + marker}
            reference = {"session": session, "message": rng.randrange(100000)}
            text = (
                "历史摘要；来源消息 [0, 1)，原文仍保留，"
                f"可通过 history.read 分页恢复\n{marker}\n"
            )
            current = {
                "id": 1,
                "session": session,
                "purpose": "summary",
                "summary_text": marker,
                "json": {"input": [source]},
                "publication_snapshot": {
                    "context_revision": revision,
                    "source_messages": [source],
                    "recovery": {"sources": [{"reference": reference}]},
                },
            }
            summary = {
                "start": 0,
                "end": 1,
                "source_digest": digest,
                "text": text,
                "generator": "model-summary/v2",
                "active": True,
            }
            part = {
                "level": 1,
                "sources": [reference],
                "source_revision": revision,
                "digest": digest,
                "generation": rng.randrange(10000),
                "text": text,
                "generator": "model-summary/v2",
            }
            resume = {
                "id": 2,
                "session": session,
                "json": {"input": [text]},
                "publication_snapshot": {
                    "context_revision": revision + 1,
                    "summaries": [summary],
                    "recovery": {"compartments": [part]},
                },
            }
            for mutation in (
                "valid",
                "inactive",
                "range",
                "digest",
                "generator",
                "level",
                "wrapped_body",
                "missing_resume",
                "revision",
                "uncaptured_source",
                "session",
            ):
                following = copy.deepcopy(resume)
                publication = following["publication_snapshot"]
                projected = publication["recovery"]["compartments"][0]
                published = publication["summaries"][0]
                if mutation == "inactive":
                    published["active"] = False
                if mutation == "range":
                    published["end"] += 1
                if mutation == "digest":
                    projected["digest"] += 1
                if mutation == "generator":
                    projected["generator"] = "unrelated-generator"
                if mutation == "level":
                    projected["level"] = 2
                if mutation == "wrapped_body":
                    published["text"] = projected["text"] = "invented " + marker
                if mutation == "missing_resume":
                    following["json"]["input"] = ["ordinary continuation"]
                if mutation == "revision":
                    projected["source_revision"] += 1
                if mutation == "uncaptured_source":
                    projected["sources"] = [{"session": session, "message": -1}]
                if mutation == "session":
                    following["session"] += 1
                result = validate_summary(current, following, [current])
                self.assertEqual(
                    result["status"] == "pass", mutation == "valid", mutation
                )


if __name__ == "__main__":
    unittest.main()
