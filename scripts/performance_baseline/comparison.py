"""Read-only comparisons over independent raw collect distributions."""

import copy
import time
from pathlib import Path
from statistics import median

from .contracts import (
    calibration,
    environment_key,
    mad,
    meter,
    sample_identity,
)
from .scenarios import business
from .storage import (
    Failure,
    MissingField,
    atomic_json,
    fields,
    read_json,
    require,
    sha256,
    text,
)


def saved_failure(value):
    fields(value, "status", "collect")
    if value["status"] == "pass":
        return
    reason = value.get("reason") or f"saved collect status: {value['status']}"
    text(reason, "collect.reason")
    statuses = {
        "correctness_error": 4,
        "environment_unstable": 5,
        "cancelled": 130,
        "incomplete": 6,
    }
    code = statuses.get(value["status"], value.get("code", 7))
    if value["status"] == "error" and "code" not in value:
        if "correctness failure" in reason:
            code = 4
        elif reason == "collection cancelled":
            code = 130
    if type(code) is not int or code not in (4, 5, 6, 130):
        code = 7
    raise Failure(reason, code, value["status"])


def measurement_fields(value, names, label):
    fields(value, "", label)
    for name in names.split():
        require(
            value.get(name) not in (None, {}, []),
            f"{label}: missing measurement {name}",
            6,
            "incomplete",
        )
    return value


def parsed_collect(value):
    saved_failure(value)
    fields(value, "schema_version kind", "collect")
    require(
        type(value["schema_version"]) is int
        and value["schema_version"] == 1
        and value["kind"] == "collect",
        "unsupported collect format",
    )
    measurement_fields(
        value, "collection_id before after business calibration", "collect"
    )
    text(value["collection_id"], "collection_id")
    try:
        before, after = meter(value["before"]), meter(value["after"])
        scenario = business(value["business"])
        derived = calibration(before, after, scenario)
    except MissingField as error:
        raise Failure(str(error), 6, "incomplete") from error
    require(
        value["calibration"] == derived,
        "collect calibration disagrees with raw results",
    )
    return value


def read_collect(path):
    path = Path(path).resolve()
    if path.is_dir():
        path = path / "collect.json"
    value = parsed_collect(read_json(path))
    measurement_fields(value, "references", "collect")
    references = measurement_fields(
        value["references"], "before after business", "references"
    )
    for key in ("before", "after", "business"):
        ref = measurement_fields(references[key], "path sha256", "reference")
        file = (path.parent / ref["path"]).resolve()
        require(file.is_relative_to(path.parent), "reference escapes collect")
        require(
            file.is_file(),
            f"missing raw measurement file: {file}",
            6,
            "incomplete",
        )
        require(sha256(file) == ref["sha256"], "raw reference digest mismatch")
        require(read_json(file) == value[key], "raw reference content mismatch")
    return value


def metric_key(metric):
    return metric["id"], metric["statistic"]


def signature(value):
    scenario = value["business"]
    identity_keys = (
        "scenario_revision",
        "workload",
        "build_profile",
        "measurement_protocol",
    )
    ident = {key: scenario["identity"][key] for key in identity_keys}
    metadata = [
        {key: item for key, item in metric.items() if key != "value"}
        for metric in scenario["metrics"]
    ]
    samples = [sample_identity(s) for s in value["before"]["samples"]]
    return {
        "meter": value["before"]["identity"],
        "configuration": value["before"]["configuration"],
        "environment": environment_key(value["before"]),
        "business": ident,
        "timing": scenario["timing"],
        "samples": sorted(samples, key=lambda x: x["id"]),
        "metrics": sorted(metadata, key=metric_key),
    }


def compatible(values):
    signatures = [signature(value) for value in values]
    unavailable = unavailable_identity(values)
    for item in signatures:
        for key in unavailable:
            item["environment"].pop(key, None)
    first = signatures[0]
    require(
        all(item == first for item in signatures[1:]),
        "measurement identities or required IDs differ",
        8,
        "incompatible",
    )


def unavailable_identity(values):
    return [
        key
        for key in ("os", "cpu", "microcode", "quota")
        if any(
            value[side]["environment"].get(key) in (None, "", [], {})
            or (key == "quota" and
                value[side]["environment"].get("quota_known") is False)
            for value in values
            for side in ("before", "after")
        )
    ]


def independent(values, count):
    require(
        len(values) == count, f"expected {count} valid independent collects", 2
    )
    require(
        len({v["collection_id"] for v in values}) == count,
        "collects must have independent collection IDs",
        2,
    )
    require(
        len({v["business"]["binary_sha256"] for v in values}) == 1,
        "each distribution must use one business binary",
        8,
        "incompatible",
    )
    compatible(values)


def establish(paths, output, name=None, update=False):
    values = [read_collect(path) for path in paths]
    independent(values, 5)
    destination = Path(output).resolve()
    if destination.exists():
        require(update, "baseline exists; use --update to preserve a backup", 2)
        previous = read_baseline(destination)
        backup = destination.with_name(
            destination.name + f".backup-{time.time_ns()}.json"
        )
        atomic_json(backup, previous)
    result = {
        "schema_version": 1,
        "kind": "baseline",
        "status": "pass",
        "name": name or destination.stem,
        "created_ns": time.time_ns(),
        "collects": copy.deepcopy(values),
    }
    atomic_json(destination, result)
    return result


def read_baseline(path):
    path = Path(path)
    if path.is_dir():
        path = path / "baseline.json"
    value = fields(
        read_json(path), "schema_version kind status collects", "baseline"
    )
    require(
        value["schema_version"] == 1
        and value["kind"] == "baseline"
        and value["status"] == "pass",
        "invalid baseline",
    )
    require(isinstance(value["collects"], list), "invalid baseline collects")
    values = [parsed_collect(item) for item in value["collects"]]
    independent(values, 5)
    return value


def reference_shifts(baseline, candidates):
    keys = [
        sample["id"]
        for sample in baseline[0]["before"]["samples"]
        if sample["required"] and sample["status"] == "pass"
    ]
    centers = {
        key: median(v["calibration"]["samples_ns"][key] for v in baseline)
        for key in keys
    }
    shifts = []
    for index, value in enumerate(candidates):
        for key, center in centers.items():
            change = value["calibration"]["samples_ns"][key] / center - 1
            if abs(change) > 0.05 + 1e-12:
                shifts.append(
                    {"run": index + 1, "id": key, "relative_change": change}
                )
    return shifts


def metric_report(key, baseline, candidates):
    def lookup(value):
        return next(
            m for m in value["calibration"]["metrics"] if metric_key(m) == key
        )

    old, new = [lookup(v) for v in baseline], [lookup(v) for v in candidates]
    raw = [m["value"] for m in old]
    center, noise = median(raw), mad(raw)
    is_time = old[0]["unit"] == "ns"
    normalized = [m["normalized"] for m in old] if is_time else []
    norm_center = median(normalized) if is_time else 0
    norm_noise = mad(normalized) if is_time else 0
    raw_hits, norm_hits, absolute_hits = [], [], []
    for metric in new:
        resolution = (metric["resolution_ns"] if is_time
                      else metric.get("resolution", 1))
        threshold = max(0.1 * center, 3 * noise, resolution)
        direction = metric.get("direction", "lower")
        change = metric["value"] - center
        if direction == "higher":
            change = -change
        if direction == "exact":
            raw_hits.append(metric["value"] != center)
        elif direction == "informational":
            raw_hits.append(False)
        elif is_time:
            raw_hits.append(change > threshold)
        else:
            raw_hits.append(change > max(0.1 * center, 3 * noise)
                            and change >= resolution)
        norm_resolution = (resolution / metric["value"]
                           * metric["normalized"]
                           if is_time and metric["value"] else 0)
        norm_change = (metric["normalized"] - norm_center) if is_time else 0
        if direction == "higher":
            norm_change = -norm_change
        norm_hits.append(
            is_time and direction not in ("exact", "informational")
            and norm_change
            > max(0.1 * norm_center, 3 * norm_noise, norm_resolution)
        )
        limit = "absolute_limit_ns" if is_time else "absolute_limit"
        absolute_hits.append(
            direction != "informational" and limit in metric
            and (metric["value"] < metric[limit] if direction == "higher"
                 else metric["value"] > metric[limit])
        )
    regression = sum(raw_hits) >= 2 or sum(absolute_hits) >= 2
    return {
        "id": key[0],
        "unit": old[0]["unit"],
        "direction": old[0].get("direction", "lower"),
        "statistic": key[1],
        "baseline_median_ns": center,
        "baseline_mad_ns": noise,
        "baseline_values_ns": raw,
        "candidate_values_ns": [m["value"] for m in new],
        "raw_hits": raw_hits,
        "absolute_hits": absolute_hits,
        "normalized_hits": norm_hits,
        "regression": regression,
        "normalized_only": sum(norm_hits) >= 2 and not regression,
    }


def compare(baseline, candidates, enforce=False):
    old = baseline["collects"]
    for item in [*old, *candidates]:
        parsed_collect(item)
    independent(old, 5)
    independent(candidates, 3)
    require(
        len({v["collection_id"] for v in [*old, *candidates]}) == 8,
        "baseline and candidate collects overlap",
        2,
    )
    compatible([*old, *candidates])
    if enforce:
        require(
            old[0]["before"]["identity"]["stability"] == "frozen",
            "enforce requires a frozen meter",
            8,
            "incompatible",
        )
    reports = [
        metric_report(metric_key(m), old, candidates)
        for m in old[0]["business"]["metrics"]
    ]
    shifts = reference_shifts(old, candidates)
    verdict = "pass"
    if any(m["regression"] for m in reports):
        verdict = "regression"
    unavailable = unavailable_identity([*old, *candidates])
    if shifts or unavailable or any(m["normalized_only"] for m in reports):
        verdict = "inconclusive"
    reasons = []
    if unavailable:
        reasons.append("strict_identity_unavailable")
    if shifts:
        reasons.append("reference_shift")
    if any(m["normalized_only"] for m in reports):
        reasons.append("normalized_only")
    return {
        "schema_version": 1,
        "status": "pass",
        "verdict": verdict,
        "mode": "enforce" if enforce else "learn",
        "reasons": reasons,
        "reference_shift": shifts,
        "unavailable_identity": unavailable,
        "metrics": reports,
    }
