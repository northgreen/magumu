"""Suite-round business envelopes with retained per-scene evidence.

One combined round shares a single before/after reference calibration. Scene
observations remain independent executions, namespaced under that round.
"""

import copy
import hashlib
import json
import os
import tempfile
from pathlib import Path

from performance_baseline.scenarios import business
from performance_baseline.storage import atomic_json, require

from .contracts import (
    check_manifest_hash,
    check_samples,
    coverage,
    digest,
    inside,
    load_manifest,
    read_json,
)
from .evidence import check_sample_counts, pty_sidecars
from .execution import progress, run, with_environment
from .timeouts import native_budget, scene_budget

PROTOCOL = "suite-shared-calibration-v1"


def definition_sha(manifest):
    """Scene definitions identify semantics across changed build artifacts."""
    value = {
        "protocol": PROTOCOL,
        "scenes": manifest["scenes"],
        "required_scenes": manifest["required_scenes"],
        "python": manifest["python"],
    }
    encoded = json.dumps(value, sort_keys=True, separators=(",", ":"))
    return hashlib.sha256(encoded.encode()).hexdigest()


def artifact(manifest, root, name):
    return inside(root, manifest["artifacts"][name]["path"])


def scene_argv(scene, manifest, root, samples, timeout):
    """Expand only named placeholders; argv stays shell-free."""
    values = {
        "python": manifest["python"]["path"],
        "scripts": str(root / "frozen/scripts"),
        "binary": str(artifact(manifest, root, scene["binary"])),
        "samples": str(samples),
        "filter": scene.get("filter", ""),
        "build_profile": manifest["build_profile"],
    }
    if "package" in scene:
        values["probe"] = str(artifact(manifest, root, f"probe-{scene['id']}"))
    argv = [part.format_map(values) for part in scene["argv"]]
    if "package" in scene:
        argv += ["--timeout", str(native_budget(timeout))]
    return argv


def merge(manifest, documents, provenance, app_sha):
    """Validate coverage and copy observations into scene namespaces."""
    required = manifest["required_scenes"]
    require(
        len(required) == len(set(required)) and required,
        "duplicate or missing required scene IDs",
        6,
        "incomplete",
    )
    require(
        coverage(required, documents)["status"] == "pass",
        "combined producer scene coverage incomplete",
        6,
        "incomplete",
    )
    require(
        set(provenance) == set(required),
        "combined provenance coverage incomplete",
        6,
        "incomplete",
    )
    metrics, times, resources, identities, timings = [], {}, {}, {}, {}
    for name in required:
        item = business(documents[name])
        require(
            item["binary_sha256"] == app_sha,
            f"scene app SHA-256 mismatch: {name}",
            8,
            "incompatible",
        )
        prefix = f"{name}::"
        identities[name] = copy.deepcopy(item["identity"])
        timings[name] = copy.deepcopy(item["timing"])
        times.update(
            {
                prefix + key: copy.deepcopy(value)
                for key, value in item["raw_samples_ns"].items()
            }
        )
        resources.update(
            {
                prefix + key: copy.deepcopy(value)
                for key, value in item.get("raw_samples", {}).items()
            }
        )
        for metric in item["metrics"]:
            metrics.append(
                {
                    **copy.deepcopy(metric),
                    "id": prefix + metric["id"],
                    "sample_key": prefix + metric["sample_key"],
                }
            )
    result = {
        "schema_version": 1,
        "status": "pass",
        "binary_sha256": app_sha,
        "identity": {
            "scenario_revision": PROTOCOL,
            "measurement_protocol": PROTOCOL,
            "build_profile": manifest["build_profile"],
            "workload": {
                "scene_definition_sha256": definition_sha(manifest),
                "required_scenes": required,
                "scene_identities": identities,
            },
        },
        "correctness": {
            "passed": True,
            "scene_coverage": coverage(required, documents),
        },
        "calibration_scope": "suite-round",
        "scene_timings": timings,
        "timing": {
            "clock": "monotonic",
            "resolution_ns": min(value["resolution_ns"] for value in timings.values()),
            "observation_interval_ns": min(
                value["observation_interval_ns"] for value in timings.values()
            ),
        },
        "metrics": metrics,
        "raw_samples_ns": times,
        "raw_samples": resources,
        "provenance": copy.deepcopy(provenance),
    }
    return business(result)


def scene_environment(scene, manifest, root, samples):
    return {
        **scene.get("env", {}),
        "MAGUMU_BASELINE_SAMPLES": str(samples),
        "MAGUMU_BASELINE_PROFILE": manifest["build_profile"],
        "PYTHONPATH": os.pathsep.join(
            [str(root / "frozen/scripts"), str(root / "frozen/packages/app/tests")]
        ),
    }


def provenance_record(path, result):
    return {
        "path": str(path),
        "sha256": digest(path),
        "binary_sha256": result["binary_sha256"],
        "producer": {
            key: copy.deepcopy(value)
            for key, value in result.items()
            if key not in ("metrics", "raw_samples_ns", "raw_samples")
        },
    }


def run_scene(scene, manifest, root, args, evidence):
    """Run one producer with a private working and temporary directory."""
    name = scene["id"]
    destination = evidence / name / "business.json"
    destination.parent.mkdir()
    timeout = scene_budget(scene, getattr(args, "scene_timeout", None))
    argv = scene_argv(scene, manifest, root, args.samples, timeout)
    if name == "pty":
        argv += ["--evidence-dir", str(destination.parent / "pty")]
    argv += ["--output", str(destination)]
    with tempfile.TemporaryDirectory(prefix="work-", dir=destination.parent) as work:
        env = scene_environment(scene, manifest, root, args.samples)
        env["TMPDIR"] = work
        run(with_environment(argv, env, manifest["python"]["path"]),
            destination.parent / "producer.log", timeout, cwd=work)
    parsed = business(read_json(destination))
    require(parsed["binary_sha256"] == manifest["artifacts"][scene["binary"]]["sha256"],
            f"scene app SHA-256 mismatch: {name}", 8, "incompatible")
    check_sample_counts(name, parsed, args.samples)
    record = provenance_record(destination, parsed)
    if name == "pty":
        record["sidecars"] = pty_sidecars(destination.parent)
    return parsed, record


def produce(args):
    """Execute declared producers once and retain failed evidence."""
    output = Path(args.output).resolve()
    require(not output.exists(), "producer output already exists", 2)
    evidence = output.parent / "evidence"
    documents, provenance = {}, {}
    required = []
    result = {"schema_version": 1, "status": "error",
              "correctness": {"passed": False}, "code": 4}
    try:
        path = Path(args.manifest).resolve()
        pinned = getattr(args, "manifest_sha256", None) or digest(path)
        manifest = load_manifest(path, pinned)
        selected = getattr(args, "scene", None)
        scenes = [scene for scene in manifest["scenes"]
                  if selected is None or scene["id"] == selected]
        require(scenes, "unknown producer scene", 2)
        check_samples(scenes, args.samples)
        required = [scene["id"] for scene in scenes]
        evidence.mkdir(parents=True, exist_ok=False)
        for scene in scenes:
            name = scene["id"]
            progress(f"producer {len(documents) + 1}/{len(scenes)}: {name}")
            check_manifest_hash(path, pinned)
            item, record = run_scene(scene, manifest, path.parent, args, evidence)
            load_manifest(path, pinned)
            documents[name], provenance[name] = item, record
            atomic_json(evidence / "progress.json", coverage(required, documents))
        if selected is None:
            app_sha = manifest["artifacts"]["app"]["sha256"]
            result = merge(manifest, documents, provenance, app_sha)
        else:
            result = {**documents[selected], "provenance": provenance,
                      "calibration_scope": "per-scene"}
        result["artifact_manifest_sha256"] = pinned
        return result
    except BaseException as error:
        result.update(reason=str(error) or type(error).__name__,
                      error_type=type(error).__name__,
                      code=getattr(error, "code", 4),
                      coverage=coverage(required, documents),
                      provenance=provenance, incomplete=True)
        if isinstance(error, KeyboardInterrupt):
            raise
        return result
    finally:
        atomic_json(output, result)


def verify_combined(measured, manifest):
    """Prove that suite coverage came from all declared scene executions."""
    item = business(measured)
    workload = item["identity"]["workload"]
    require(
        item.get("calibration_scope") == "suite-round"
        and workload["scene_definition_sha256"] == definition_sha(manifest),
        "combined scene definition mismatch",
        8,
        "incompatible",
    )
    required = manifest["required_scenes"]
    require(
        workload["required_scenes"] == required
        and coverage(required, workload["scene_identities"])["status"] == "pass",
        "combined semantic coverage incomplete",
        6,
        "incomplete",
    )
    source = {}
    for name in required:
        record = item["provenance"][name]
        require(
            digest(record["path"]) == record["sha256"],
            f"scene evidence SHA-256 mismatch: {name}",
            8,
            "incompatible",
        )
        source[name] = business(read_json(record["path"]))
    expected = merge(manifest, source, item["provenance"], item["binary_sha256"])
    for key in (
        "identity",
        "metrics",
        "raw_samples_ns",
        "raw_samples",
        "scene_timings",
        "timing",
        "correctness",
    ):
        require(
            item[key] == expected[key],
            f"combined envelope disagrees with scene evidence: {key}",
            8,
            "incompatible",
        )
    return item
