"""Canonical reference membership and supported-unit aggregation."""

import math
import re

from .storage import fields, number, require

GROUPS = {
    "Ui": "integer",
    "Uf": "floating",
    "Uv": "vector",
    "Uc": "control",
    "Um": "memory",
    "Uq": "cooperation",
}
SINGLE = ["Ui", "Uf", "Uv", "Uc", "Um"]


def geometric(values):
    require(bool(values), "empty unit membership")
    return math.exp(sum(math.log(x) for x in values) / len(values))


def members(identity, samples):
    mapping = identity["unit_members"]
    require(isinstance(mapping, dict), "unit_members must be an object")
    expected = {}
    for unit, group in GROUPS.items():
        expected[unit] = sorted(
            item["id"]
            for item in samples.values()
            if item["group"] == group
            and (item["required"] or (
                group == "cooperation"
                and item["status"] == "unsupported"
                and item.get("reason") == "reference domain not selected"
            ))
            and (item["status"] == "pass" or group == "cooperation")
        )
    for item in samples.values():
        if item["group"] == "parallel":
            mode = item["mode"]
            require(
                mode in ("fixed_total", "fixed_per_thread"),
                "unknown parallel work mode",
            )
            prefix = "Up" if mode == "fixed_total" else "Up_independent"
            unit = f"{prefix}_{item['threads']}"
            expected.setdefault(unit, []).append(item["id"])
    expected["Us"] = SINGLE
    require(set(mapping) == set(expected), "unit_members unit set mismatch")
    require(
        all(expected[unit] for unit in GROUPS),
        "missing required reference group",
        6,
        "incomplete",
    )
    for unit, ids in expected.items():
        declared = mapping[unit]
        require(
            isinstance(declared, list)
            and all(isinstance(item, str) for item in declared),
            f"{unit}: expected member IDs",
        )
        require(
            len(declared) == len(set(declared))
            and bool(declared)
            and set(declared) == set(ids),
            f"{unit}: forged or incomplete unit_members",
        )
    return expected


def units(samples, mapping):
    result = {}
    for unit, ids in mapping.items():
        if unit != "Us":
            result[unit] = (
                geometric([samples[item] for item in ids])
                if all(item in samples for item in ids)
                else None
            )
    require(
        all(result[unit] is not None for unit in SINGLE),
        "missing supported base reference group",
        6,
        "incomplete",
    )
    result["Us"] = geometric([result[unit] for unit in SINGLE])
    return result


def verify_reported_units(reported, computed, threads):
    fields(reported, "", "units_ns")
    for name in reported.keys() - computed.keys():
        match = re.fullmatch(r"Up_(?:independent_)?([1-9][0-9]*)", name)
        require(
            match is not None
            and int(match[1]) > threads
            and reported[name] is None,
            f"{name}: unexpected available reference unit",
        )
    require(computed.keys() <= reported.keys(), "units_ns set mismatch")
    for key, actual in computed.items():
        declared = reported[key]
        if actual is None:
            require(declared is None, f"{key}: unavailable unit must be null")
            continue
        number(declared, key, True)
        require(
            math.isclose(actual, declared, rel_tol=1e-6),
            f"{key}: unit disagrees with members",
        )
