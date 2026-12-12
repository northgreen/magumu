"""Scenario raw-series parsing and nearest-rank statistic verification."""

import math

from .storage import digest, fields, integer, number, require, text

PERCENTILES = {"p50": 0.5, "p95": 0.95, "p99": 0.99, "median": 0.5, "max": 1}


def nearest_rank(values, statistic):
    ordered = sorted(values)
    return ordered[math.ceil(len(ordered) * PERCENTILES[statistic]) - 1]


def raw_series(value):
    require(
        isinstance(value, dict) and value,
        "missing raw_samples_ns",
        6,
        "incomplete",
    )
    for key, samples in value.items():
        text(key, "raw series ID")
        require(
            isinstance(samples, list) and len(samples) >= 100,
            f"{key}: at least 100 raw observations required",
            6,
            "incomplete",
        )
        for item in samples:
            number(item, f"{key}: raw observation")
    return value


def metric(value, series, timing):
    fields(
        value,
        "id unit statistic value resolution_ns reference_unit "
        "sample_key sample_count",
        "metric",
    )
    text(value["id"], "metric.id")
    text(value["sample_key"], "sample_key")
    require(
        value["sample_key"] in series,
        "metric references absent raw series",
        6,
        "incomplete",
    )
    samples = series[value["sample_key"]]
    integer(value["sample_count"], "sample_count", 100)
    require(
        value["sample_count"] == len(samples),
        "sample_count disagrees with raw series",
    )
    require(value["unit"] == "ns", "metric unit must be ns")
    require(value["statistic"] in PERCENTILES, "unsupported metric statistic")
    text(value["reference_unit"], "reference_unit")
    number(value["value"], "metric.value")
    number(value["resolution_ns"], "resolution_ns", True)
    require(
        value["resolution_ns"]
        >= max(timing["resolution_ns"], timing["observation_interval_ns"]),
        "metric resolution understates clock or observation resolution",
    )
    expected = nearest_rank(samples, value["statistic"])
    require(
        value["value"] == expected,
        f"{value['id']}: statistic disagrees with nearest-rank raw data",
    )
    if "absolute_limit_ns" in value:
        number(value["absolute_limit_ns"], "absolute_limit_ns", True)
    return {**value, "value": expected}


def business(value):
    fields(
        value,
        "schema_version status identity binary_sha256 metrics "
        "correctness raw_samples_ns timing",
        "business",
    )
    require(
        type(value["schema_version"]) is int and value["schema_version"] == 1,
        "unsupported business schema",
    )
    require(value["status"] in ("pass", "error"), "invalid business status")
    correct = fields(value["correctness"], "passed", "correctness")
    require(correct["passed"] is True, "business correctness failure", 4)
    require(value["status"] == "pass", "business producer reports error", 7)
    ident = fields(
        value["identity"],
        "scenario_revision workload build_profile measurement_protocol",
        "business.identity",
    )
    for key in ("scenario_revision", "build_profile", "measurement_protocol"):
        text(ident[key], key)
    require(ident["workload"] not in (None, "", {}, []), "missing workload")
    digest(value["binary_sha256"], "business.binary_sha256")
    timing = fields(
        value["timing"],
        "clock resolution_ns observation_interval_ns",
        "business.timing",
    )
    require(timing["clock"] == "monotonic", "business clock must be monotonic")
    number(timing["resolution_ns"], "timing.resolution_ns", True)
    number(timing["observation_interval_ns"], "observation_interval_ns")
    series = raw_series(value["raw_samples_ns"])
    require(
        isinstance(value["metrics"], list) and value["metrics"],
        "missing business metrics",
        6,
        "incomplete",
    )
    metrics = [metric(item, series, timing) for item in value["metrics"]]
    keys = [(item["id"], item["statistic"]) for item in metrics]
    require(len(keys) == len(set(keys)), "duplicate metric ID/statistic")
    return {**value, "metrics": metrics}
