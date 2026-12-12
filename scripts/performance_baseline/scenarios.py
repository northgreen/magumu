"""Parse raw time and resource series before deriving performance metrics."""

import math

from .storage import digest, fields, integer, number, require, text

PERCENTILES = {"p50": 0.5, "p95": 0.95, "p99": 0.99, "median": 0.5, "max": 1}
RESOURCE_UNITS = {"bytes", "count"}


def nearest_rank(values, statistic):
    ordered = sorted(values)
    return ordered[math.ceil(len(ordered) * PERCENTILES[statistic]) - 1]


def raw_series(value, label="raw_samples_ns", allow_empty=False):
    require(
        isinstance(value, dict) and (bool(value) or allow_empty),
        f"missing {label}",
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


def resources(value):
    fields(value, "", "raw_samples")
    result = {}
    for key, item in value.items():
        fields(item, "unit values", f"raw_samples.{key}")
        require(item["unit"] in RESOURCE_UNITS, "invalid resource unit")
        raw_series({key: item["values"]}, "raw_samples")
        for observation in item["values"]:
            integer(observation, f"{key}: resource observation", 0)
        result[key] = item
    return result


def metric(value, series, timing, resource_series=None):
    fields(
        value,
        "id unit statistic value reference_unit sample_key sample_count",
        "metric",
    )
    text(value["id"], "metric.id")
    text(value["sample_key"], "sample_key")
    unit, key = value["unit"], value["sample_key"]
    require(unit in {"ns", *RESOURCE_UNITS}, "unsupported metric unit")
    require(value.get("direction", "lower")
            in ("lower", "higher", "exact", "informational"),
            "unsupported metric direction")
    if unit == "ns":
        require(key in series, "metric references absent raw series", 6, "incomplete")
        samples = series[key]
        text(value["reference_unit"], "reference_unit")
        fields(value, "resolution_ns", "time metric")
        resolution = number(value["resolution_ns"], "resolution_ns", True)
        require(
            resolution
            >= max(timing["resolution_ns"], timing["observation_interval_ns"]),
            "metric resolution understates clock or observation resolution",
        )
    else:
        require(
            resource_series is not None and key in resource_series,
            "metric references absent resource series",
            6,
            "incomplete",
        )
        source = resource_series[key]
        require(source["unit"] == unit, "resource unit mismatch")
        require(
            value["reference_unit"] is None,
            "resource metric must not use a time reference unit",
        )
        samples = source["values"]
        resolution = number(value.get("resolution", 1), "resolution", True)
        require(resolution >= 1, "resource precision must be at least one")
    integer(value["sample_count"], "sample_count", 100)
    require(
        value["sample_count"] == len(samples), "sample_count disagrees with raw series"
    )
    require(value["statistic"] in PERCENTILES, "unsupported metric statistic")
    number(value["value"], "metric.value")
    expected = nearest_rank(samples, value["statistic"])
    require(
        value["value"] == expected,
        f"{value['id']}: statistic disagrees with nearest-rank raw data",
    )
    limit = "absolute_limit_ns" if unit == "ns" else "absolute_limit"
    if limit in value:
        number(value[limit], limit, True)
    return {**value, "value": expected}


def business(value):
    fields(value, "schema_version status", "business")
    require(
        type(value["schema_version"]) is int and value["schema_version"] == 1,
        "unsupported business schema",
    )
    require(value["status"] in ("pass", "error"), "invalid business status")
    correct = fields(value.get("correctness"), "passed", "correctness")
    require(correct["passed"] is True, "business correctness failure", 4)
    require(value["status"] == "pass", "business producer reports error", 7)
    fields(value, "identity binary_sha256 metrics raw_samples_ns timing", "business")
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
    resource_series = resources(value.get("raw_samples", {}))
    series = raw_series(value["raw_samples_ns"], allow_empty=bool(resource_series))
    require(
        not (series.keys() & resource_series.keys()),
        "time and resource series IDs must be distinct",
    )
    require(
        isinstance(value["metrics"], list) and value["metrics"],
        "missing business metrics",
        6,
        "incomplete",
    )
    metrics = [
        metric(item, series, timing, resource_series) for item in value["metrics"]
    ]
    keys = [(item["id"], item["statistic"]) for item in metrics]
    require(len(keys) == len(set(keys)), "duplicate metric ID/statistic")
    return {**value, "metrics": metrics}
