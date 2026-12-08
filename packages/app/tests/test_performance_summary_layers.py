"""正式层身份的随机合成回归，全程隔离宿主。"""

import copy
import random

from performance_analysis import validate_summary


def self_test(cases=1000):
    """末层投影绑定同次原始来源，拒绝修订与来源串组。"""
    rng = random.Random(20261204)
    checks = 0
    for _ in range(cases):
        count = rng.choice((2, 3))
        session = rng.randrange(1, 10000)
        revision = rng.randrange(1, 100000)
        markers = [f"SUMMARY_{rng.getrandbits(128):032x}" for _ in range(count)]
        source = {
            "role": "user",
            "content": f"原始事实 {rng.getrandbits(128):032x}",
        }
        reference = {
            "session": session,
            "message": rng.randrange(1, 100000),
            "digest": rng.getrandbits(64),
        }
        records = [
            {
                "id": index + 1,
                "purpose": "historian",
                "session": session,
                "summary_text": marker,
                "json": {"input": [source]},
                "publication_snapshot": {
                    "context_revision": revision,
                    "source_messages": [source],
                    "recovery": {"sources": [{"reference": reference}]},
                },
            }
            for index, marker in enumerate(markers)
        ]
        digest, generation = rng.getrandbits(64), rng.randrange(10000)
        parts = [
            {
                "level": index + 1,
                "sources": [reference],
                "source_revision": revision,
                "digest": digest,
                "generation": generation,
                "text": marker,
            }
            for index, marker in enumerate(markers)
        ]
        resume = {
            "id": count + 1,
            "session": session,
            "json": {"input": [markers[-1]]},
            "publication_snapshot": {
                "context_revision": revision + 1,
                "recovery": {"compartments": parts},
            },
        }
        mutations = (
            "valid",
            "generation",
            "sources",
            "session",
            "missing_last",
            "missing_first",
            "duplicate",
            "illegal",
            "old_marker",
            "interference",
            "unknown_last",
            "stale_revision",
            "uncaptured_source",
            "missing_capture",
        )
        for mutation in mutations:
            following = copy.deepcopy(resume)
            current_records = copy.deepcopy(records)
            group = following["publication_snapshot"]["recovery"][
                "compartments"
            ]
            if mutation in ("generation", "sources"):
                extra = copy.deepcopy(parts)
                for part in extra:
                    part["text"] = f"unrelated marker {part['level']}"
                    if mutation == "generation":
                        part["generation"] += 1
                    else:
                        part["sources"][0]["message"] += 1
                group.extend(extra)
            if mutation == "session":
                following["session"] += 1
            if mutation in ("missing_last", "missing_first"):
                group.pop(-1 if mutation == "missing_last" else 0)
            if mutation == "duplicate":
                group.append(copy.deepcopy(group[0]))
            if mutation == "illegal":
                group[-1]["level"] = 0
            if mutation in ("old_marker", "interference"):
                following["json"]["input"] = markers[:-1] + ["unrelated marker"]
            if mutation == "unknown_last":
                group[-1]["text"] = "unrecorded response"
            if mutation == "stale_revision":
                for part in group:
                    part["source_revision"] += 1
            if mutation == "uncaptured_source":
                for part in group:
                    part["sources"] = [{**reference, "message": 0}]
            if mutation == "missing_capture":
                for record in current_records:
                    record["publication_snapshot"]["recovery"]["sources"] = []
            passed = all(
                validate_summary(record, following, current_records)["status"]
                == "pass"
                for record in current_records
            )
            assert passed == (
                mutation in ("valid", "generation", "sources")
            ), mutation
            checks += 1
    return {"status": "pass", "random_cases": cases, "checks": checks}


if __name__ == "__main__":
    print(self_test())
