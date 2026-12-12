"""Parse the meter and scenario contracts before calculating results."""

import math
from statistics import median

from .reference_units import GROUPS, members, units, verify_reported_units
from .storage import digest, fields, integer, number, require, text


def mad(values):
    center = median(values)
    return median(abs(value - center) for value in values)


def header(value, statuses):
    fields(value, "schema_version status", "result")
    require(
        type(value["schema_version"]) is int and value["schema_version"] == 1,
        "unsupported schema_version",
    )
    require(value["status"] in statuses, "invalid result status")
    if value.get("exit_code") == 130:
        require(False, "meter cancelled", 130, "incomplete")
    if value["status"] == "environment_unstable":
        require(
            False,
            "meter reports unstable environment",
            5,
            "environment_unstable",
        )
    if value["status"] == "incomplete":
        require(False, "measurement incomplete", 6, "incomplete")
    if value["status"] == "error":
        incorrect = value.get("correctness", {}).get("passed") is False
        code = 4 if incorrect or value.get("exit_code") == 4 else 7
        require(False, "producer reports error", code)


def environment(value):
    fields(value, "machine_id os cpu affinity quota clock", "environment")
    for key in ("machine_id", "affinity", "clock"):
        require(
            value[key] is not None and value[key] not in ("", [], {}),
            f"environment identity missing: {key}",
            8,
            "incompatible",
        )
    text(value["machine_id"], "machine_id")
    if value["quota"] is None or value.get("quota_known") is False:
        reason = value.get("quota_reason")
        require(isinstance(reason, str) and bool(reason.strip()),
                "unknown quota requires a resource diagnostic reason",
                8, "incompatible")
    if value["quota"] is not None:
        number(value["quota"], "environment.quota", True)
    affinity = value["affinity"]
    require(
        isinstance(affinity, list) and bool(affinity),
        "affinity must contain CPU IDs",
    )
    for cpu in affinity:
        integer(cpu, "affinity CPU", 0)
    require(len(affinity) == len(set(affinity)), "duplicate affinity CPU IDs")
    for key in ("os", "cpu", "microcode"):
        if value.get(key) in (None, "", [], {}):
            reasons = value.get("unavailable_reasons", {})
            reason = (
                value.get(key + "_reason")
                or value.get(key + "_unavailable_reason")
                or reasons.get(key)
            )
            text(reason, f"{key}: unavailable identity requires reason")
    return value


def resource_limited(value, configuration):
    if configuration is None:
        return False
    if value["group"] not in ("cooperation", "parallel"):
        return False
    threads = value.get("threads")
    reason = value.get("reason")
    if (type(threads) is not int or threads <= configuration["threads"]
            or not isinstance(reason, str)):
        return False
    reason = reason.lower()
    resources = ("quota", "affinity", "thread", "cpu", "resource")
    limits = ("limit", "insufficient", "unavailable", "unknown",
              "restricted", "exceeds", "conservative", "not enough")
    return any(word in reason for word in resources) and any(
        word in reason for word in limits)


def sample(value, configuration=None):
    fields(value, "id group status required", "sample")
    text(value["id"], "sample.id")
    text(value["group"], "sample.group")
    require(type(value["required"]) is bool, "required must be boolean")
    require(
        value["status"] in ("pass", "unsupported", "incomplete", "error"),
        "invalid sample status",
    )
    require(value["status"] != "error", "sample correctness failure", 4)
    require(
        value["status"] != "incomplete", "sample incomplete", 6, "incomplete"
    )
    if value["status"] == "unsupported":
        selected_out = (
            configuration is not None
            and configuration.get("profile") == "cpu-single"
            and value["group"] in ("parallel", "cooperation")
            and value.get("reason") == "reference domain not selected"
        )
        require(
            not value["required"] or selected_out
            or resource_limited(value, configuration),
            "required sample unsupported",
            6,
            "incomplete",
        )
        if value["group"] == "parallel":
            fields(value, "threads mode", "unsupported parallel sample")
            integer(value["threads"], "parallel.threads")
            text(value["mode"], "parallel.mode")
        return value
    fields(
        value,
        "correctness median_ns mad_ns raw_ns raw_batch_ns "
        "batch_repeats work_units "
        "working_set_bytes threads mode",
        "sample",
    )
    integer(value["batch_repeats"], "batch_repeats")
    integer(value["threads"], "threads")
    integer(value["working_set_bytes"], "working_set_bytes", 0)
    number(value["work_units"], "work_units", True)
    text(value["mode"], "mode")
    raw = value["raw_ns"]
    require(
        isinstance(raw, list) and len(raw) == 9,
        "sample must contain nine standard-work timings",
        6,
        "incomplete",
    )
    times = [number(x, "raw_ns", True) for x in raw]
    batches = value["raw_batch_ns"]
    require(
        isinstance(batches, list) and len(batches) == 9,
        "expected nine raw_batch_ns values",
        6,
        "incomplete",
    )
    for batch, elapsed in zip(batches, times):
        number(batch, "raw_batch_ns", True)
        require(
            math.isclose(batch / value["batch_repeats"], elapsed, rel_tol=1e-9),
            "raw batches disagree with standard-work samples",
        )
    for key, actual in (("median_ns", median(times)), ("mad_ns", mad(times))):
        number(value[key], key, key == "median_ns")
        require(
            math.isclose(value[key], actual, rel_tol=1e-6, abs_tol=1e-9),
            f"sample {key} disagrees with raw",
        )
    if "correctness" in value:
        correctness = value["correctness"]
        passed = (
            correctness.get("passed")
            if isinstance(correctness, dict)
            else correctness
        )
        require(passed is True, "sample correctness failure", 4)
    return value


def sample_identity(value):
    keys = (
        "id",
        "group",
        "status",
        "required",
        "work_units",
        "working_set_bytes",
        "threads",
        "mode",
    )
    return {key: value.get(key) for key in keys}


def meter(value):
    header(value, ("pass", "environment_unstable", "incomplete", "error"))
    fields(
        value, "identity environment configuration samples units_ns", "meter"
    )
    ident = fields(
        value["identity"],
        "suite_revision kernel_revision "
        "manifest_sha256 binary_sha256 build_identity isa_profile "
        "unit_members stability",
        "meter.identity",
    )
    for key in ("suite_revision", "kernel_revision", "isa_profile"):
        text(ident[key], key)
    for key in ("manifest_sha256", "binary_sha256"):
        digest(ident[key], key)
    require(
        ident["build_identity"] not in (None, "", {}, []),
        "missing build_identity",
    )
    require(
        ident["stability"] in ("experimental", "frozen"),
        "invalid meter stability",
    )
    environment(value["environment"])
    config = fields(value["configuration"], "profile threads", "configuration")
    text(config["profile"], "profile")
    integer(config["threads"], "configuration.threads")
    require(
        isinstance(value["samples"], list) and value["samples"],
        "missing samples",
        6,
        "incomplete",
    )
    parsed = [sample(item, config) for item in value["samples"]]
    by_id = {item["id"]: item for item in parsed}
    require(len(by_id) == len(parsed), "duplicate sample IDs")
    require(
        all(s["group"] in set(GROUPS.values()) | {"parallel"} for s in parsed),
        "unknown sample group",
    )
    mapping = members(ident, by_id)
    computed = units(
        {
            key: s["median_ns"]
            for key, s in by_id.items()
            if s["status"] == "pass"
        },
        mapping,
    )
    verify_reported_units(value["units_ns"], computed, config["threads"])
    return value


def calibration(before, after, scenario):
    require(
        before["identity"] == after["identity"],
        "before/after meter identity mismatch",
        8,
        "incompatible",
    )
    require(
        before["environment"] == after["environment"]
        or environment_key(before) == environment_key(after),
        "before/after environment mismatch",
        8,
        "incompatible",
    )
    require(
        before["configuration"] == after["configuration"],
        "before/after configuration mismatch",
        8,
        "incompatible",
    )
    left = {s["id"]: s for s in before["samples"]}
    right = {s["id"]: s for s in after["samples"]}
    require(
        left.keys() == right.keys(),
        "before/after sample IDs mismatch",
        6,
        "incomplete",
    )
    averages, drift = {}, {}
    for key, first in left.items():
        second = right[key]
        require(
            sample_identity(first) == sample_identity(second),
            f"{key}: sample identity mismatch",
            8,
            "incompatible",
        )
        if first["status"] != "pass":
            continue
        drift[key] = abs(second["median_ns"] / first["median_ns"] - 1)
        noisy = any(
            s["mad_ns"] / s["median_ns"] > 0.05 for s in (first, second)
        )
        require(
            not first["required"] or (drift[key] <= 0.05 + 1e-12 and not noisy),
            f"{key}: reference drift or MAD exceeds 5%",
            5,
            "environment_unstable",
        )
        averages[key] = (first["median_ns"] + second["median_ns"]) / 2
    reference = units(averages, members(before["identity"], left))
    normalized = []
    for metric in scenario["metrics"]:
        if metric["unit"] != "ns":
            normalized.append({**metric, "normalized": None})
            continue
        unit = metric["reference_unit"]
        require(unit in reference and reference[unit] is not None,
                f"unavailable reference unit: {unit}", 6, "incomplete")
        normalized.append(
            {**metric, "normalized": metric["value"] / reference[unit]}
        )
    return {
        "samples_ns": averages,
        "drift": drift,
        "units_ns": reference,
        "metrics": normalized,
    }


def environment_key(result):
    env = result["environment"]
    keys = (
        "machine_id",
        "os",
        "cpu",
        "affinity",
        "quota",
        "clock",
        "microcode",
        "smt",
        "smt_active",
        "placement",
        "virtualization",
    )
    result = {key: env.get(key) for key in keys}
    if isinstance(result["clock"], dict):
        result["clock"] = {
            key: result["clock"].get(key) for key in ("id", "resolution_ns")
        }
    return result
