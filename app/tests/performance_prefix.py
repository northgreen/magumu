"""2026 本地审计的有序字节投影与最近秩统计。"""

import json
import math
import random

INPUT_FIELDS = {"instructions", "input", "messages", "tools"}


def encoded(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":")).encode(
        "utf-8"
    )


def lcp(left, right):
    for index, (before, after) in enumerate(zip(left, right)):
        if before != after:
            return index
    return min(len(left), len(right))


def prefix_pair(before, after):
    common = lcp(before, after)
    return {
        "previous_bytes": len(before),
        "current_bytes": len(after),
        "lcp_bytes": common,
        "lcp_over_min": (
            common / min(len(before), len(after)) if before and after else None
        ),
        "lcp_over_current": common / len(after) if after else None,
    }


def semantic_bytes(body):
    # Preserve actual top-level field order and all nested field/item order.
    # No sorting, normalization of text, removal of IDs, or role coalescing.
    return encoded(
        {key: value for key, value in body.items() if key in INPUT_FIELDS}
    )


def control_bytes(body):
    return encoded(
        {key: value for key, value in body.items() if key not in INPUT_FIELDS}
    )


def system_bytes(body):
    if "messages" in body:
        return encoded(
            [
                item
                for item in body["messages"]
                if item.get("role") in ("system", "developer")
            ]
        )
    return (
        encoded(
            {
                key: value
                for key, value in body.items()
                if key == "instructions" or key == "input"
            }
        )
        if "input" not in body
        else encoded(
            {
                "instructions": body.get("instructions"),
                "input": [
                    item
                    for item in body["input"]
                    if isinstance(item, dict)
                    and item.get("role") in ("system", "developer")
                ],
            }
        )
    )


def first_difference(before, after, path="$", ordered=True):
    if type(before) is not type(after):
        return path + "::<type>"
    if isinstance(before, dict):
        for index, key in enumerate(before):
            if ordered and index >= len(after):
                return path + "." + key + "::<missing>"
            if ordered and key != list(after)[index]:
                return f"{path}::<key[{index}]>"
            if key not in after:
                return path + "." + key + "::<missing>"
            difference = first_difference(
                before[key], after[key], path + "." + key
            )
            if difference:
                return difference
        return path + "::<extra-key>" if len(before) != len(after) else None
    if isinstance(before, list):
        for index, (left, right) in enumerate(zip(before, after)):
            difference = first_difference(left, right, f"{path}[{index}]")
            if difference:
                return difference
        return (
            f"{path}[{min(len(before), len(after))}]::<length>"
            if len(before) != len(after)
            else None
        )
    return path if before != after else None


def compare_requests(previous, current):
    before, after = previous["json"], current["json"]
    return {
        "wire_body": prefix_pair(previous["raw"], current["raw"]),
        "http_wire": prefix_pair(previous["http"], current["http"]),
        "semantic": prefix_pair(semantic_bytes(before), semantic_bytes(after)),
        "controls": prefix_pair(control_bytes(before), control_bytes(after)),
        "tool_schema": prefix_pair(
            encoded(before.get("tools")), encoded(after.get("tools"))
        ),
        "system": prefix_pair(system_bytes(before), system_bytes(after)),
        "first_json_difference": first_difference(before, after),
        "semantic_encoding": (
            "insertion-ordered compact UTF-8 JSON of actual "
            "instructions/input/messages/tools fields"
        ),
        "token_method": (
            "byte-based only; no tokenizer; no supplier cache measurement"
        ),
    }


def distribution(values):
    ordered = sorted(values)
    result = {"n": len(ordered), "method": "nearest-rank", "unit": "ms"}
    if not ordered:
        return result
    result.update(
        {
            f"p{percent}": ordered[math.ceil(percent / 100 * len(ordered)) - 1]
            for percent in (50, 95, 99)
        }
    )
    result["p99_note"] = (
        "descriptive near-maximum; small sample"
        if len(ordered) < 100
        else "nearest-rank"
    )
    return result


def self_test(seed=20261202, cases=1000):
    randomizer = random.Random(seed)
    for _ in range(cases):
        before = randomizer.randbytes(randomizer.randrange(1, 2048))
        suffix = randomizer.randbytes(randomizer.randrange(1, 100))
        assert lcp(before, before + suffix) == len(before)
        position = randomizer.randrange(len(before))
        mutation = (
            before[:position]
            + bytes([before[position] ^ 1])
            + before[position + 1 :]
        )
        assert lcp(before, mutation) == position
        assert prefix_pair(before, before + suffix)["lcp_over_min"] == 1
        assert lcp(before, mutation) == lcp(mutation, before)
        old = {"messages": [{"role": "user", "content": before.hex()}]}
        appended = {
            "messages": old["messages"]
            + [{"role": "assistant", "content": suffix.hex()}]
        }
        assert first_difference(old, appended) == "$.messages[1]::<length>"
        assert (
            lcp(semantic_bytes(old), semantic_bytes(appended))
            == len(semantic_bytes(old)) - 2
        )
        mutated = {"messages": [{"role": "user", "content": mutation.hex()}]}
        assert first_difference(old, mutated) == "$.messages[0].content"
        with_tail_key = {**mutated, "tail": suffix.hex()}
        assert first_difference(old, with_tail_key) == "$.messages[0].content"
    body = {
        "model": "x",
        "messages": [{"role": "tool", "tool_call_id": "a", "content": "中文"}],
        "tools": [],
    }
    changed = json.loads(json.dumps(body))
    changed["messages"][0]["tool_call_id"] = "b"
    assert first_difference(body, changed) == "$.messages[0].tool_call_id"
    assert semantic_bytes(body) != semantic_bytes(changed)
    assert control_bytes(body) == control_bytes(changed)
    assert distribution(range(1, 31))["p95"] == 29
    assert first_difference({"a": 1, "b": 2}, {"a": 3, "b": 2, "c": 4}) == "$.a"
    assert first_difference({"a": 1, "b": 2}, {"a": 1, "c": 2}) == "$::<key[1]>"
    return {
        "status": "pass",
        "seed": seed,
        "random_cases": cases,
        "checks_per_case": 8,
    }
