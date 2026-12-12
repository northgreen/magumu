"""Serial independent rounds and strict full-coverage learn/compare reports."""

import json
import os
from pathlib import Path

from performance_baseline.comparison import (
    compare,
    establish,
    read_baseline,
    read_collect,
)
from performance_baseline.storage import atomic_json, require

from .contracts import coverage, digest, inside, load_manifest, new_directory, read_json
from .execution import attempt_command, progress, run, with_environment
from .producing import verify_combined


def producer_command(args, scene, manifest, root, pinned):
    """Route each calibration attempt through the same evidence writer."""
    argv = [manifest["python"]["path"],
            str(root / "frozen/scripts/performance_suite.py"), "produce",
            "--manifest", str(Path(args.manifest).resolve()),
            "--manifest-sha256", pinned, "--samples", str(args.samples)]
    timeout = getattr(args, "scene_timeout", None)
    if timeout is not None:
        argv += ["--scene-timeout", str(timeout)]
    if scene["id"] != "suite":
        argv += ["--scene", scene["id"]]
    return attempt_command(argv)


def combined_scene(path, scene_timeout):
    """Execute every frozen producer once inside one calibrated round."""
    argv = [
        "{python}",
        "{scripts}/performance_suite.py",
        "produce",
        "--manifest",
        str(path),
        "--samples",
        "{samples}",
    ]
    if scene_timeout is not None:
        argv += ["--scene-timeout", str(scene_timeout)]
    return {"id": "suite", "binary": "app", "argv": argv}


def artifact(manifest, root, name):
    return inside(root, manifest["artifacts"][name]["path"])


def scene_argv(scene, manifest, root, samples):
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
    return [part.format_map(values) for part in scene["argv"]]


def collector_argv(args, scene, manifest, root, meter, output):
    producer = scene
    if scene["id"] == "pty":
        producer = combined_scene(Path(args.manifest).resolve(),
                                  getattr(args, "scene_timeout", None))
        producer["argv"] += ["--scene", "pty"]
    argv = [
        manifest["python"]["path"],
        str(root / "frozen/scripts/performance_baseline.py"),
        "collect",
        "--meter",
        str(meter),
        "--binary",
        str(artifact(manifest, root, scene["binary"])),
        "--scenario-command",
        json.dumps(scene_argv(producer, manifest, root, args.samples)),
        "--meter-profile",
        args.profile,
        "--meter-pin",
        args.meter_pin,
        "--output",
        str(output),
        "--retries",
        str(args.retries),
        "--meter-timeout",
        str(args.meter_timeout),
        "--scenario-timeout",
        str(args.scenario_timeout),
    ]
    if args.threads is not None:
        argv += ["--threads", str(args.threads)]
    for name in ("batch", "warmup"):
        value = getattr(args, f"meter_{name}_ms", None)
        if value is not None:
            argv += [f"--meter-{name}-ms", str(value)]
    return argv


def run_round(args, scene, manifest, root, meter, output):
    """Prefix the producer environment without leaking it to the next scene."""
    environment = {
        **scene.get("env", {}),
        "MAGUMU_BASELINE_SAMPLES": str(args.samples),
        "MAGUMU_BASELINE_PROFILE": manifest["build_profile"],
        "MAGUMU_METER_PROFILE": args.profile,
        "PYTHONPATH": os.pathsep.join([
            str(root / "frozen/scripts"),
            str(root / "frozen/packages/app/tests"),
        ]),
    }
    argv = collector_argv(args, scene, manifest, root, meter, output)
    run(with_environment(argv, environment, manifest["python"]["path"]),
        output.parent / f"{output.name}.log", args.round_timeout)
    return read_collect(output)


def selected_scenes(manifest, selected):
    names = set(selected or manifest["required_scenes"])
    require(names <= set(manifest["required_scenes"]),
            "unknown scene selection")
    return [scene for scene in manifest["scenes"] if scene["id"] in names]


def collect(args):
    path = Path(args.manifest).resolve()
    manifest = load_manifest(path)
    scenes = selected_scenes(manifest, args.scene)
    combined = getattr(args, "combined", False)
    require(not combined or not args.scene,
            "combined collection requires all registered scenes", 2)
    if args.profile == "cpu-single":
        require(args.threads == 1 and args.meter_pin == "physical",
                "cpu-single requires --threads 1 --meter-pin physical", 2)
        for scene in scenes:
            require(not any(unit.startswith(("Up", "Uq")) for unit in
                            scene.get("reference_units", ["Us"])),
                    f"cpu-single cannot supply Up/Uq for {scene['id']}", 8,
                    "incompatible")
    if combined:
        scenes = [combined_scene(path, args.scene_timeout)]
    required = [scene["id"] for scene in scenes] if combined else (
        manifest["required_scenes"])
    output = new_directory(args.output)
    root = path.parent
    status = {
        "schema_version": 1,
        "status": "incomplete",
        "manifest": str(path),
        "manifest_sha256": digest(path),
        "python": manifest["python"],
        "required_scenes": required,
        "producer_scenes": manifest["required_scenes"],
        "combined": combined,
        "calibration_scope": "suite-round" if combined else "per-scene",
        "selected_scenes": [scene["id"] for scene in scenes],
        "rounds": args.rounds,
        "samples": args.samples,
        "profile": args.profile,
        "threads": args.threads,
        "meter_pin": args.meter_pin,
        "scenes": {},
    }
    try:
        meter = artifact(manifest, root, "meter")
        require(
            digest(args.meter) == digest(meter),
            "meter differs from frozen manifest",
            8,
            "incompatible",
        )
        for scene in scenes:
            records = status["scenes"].setdefault(scene["id"], [])
            for index in range(args.rounds):
                progress(f"{scene['id']} round {index + 1}/{args.rounds}")
                load_manifest(path)
                destination = output / scene["id"] / f"round-{index + 1}"
                measured = run_round(
                    args, scene, manifest, root, meter, destination)
                if combined:
                    verify_combined(measured["business"], manifest)
                    require(measured["business"]["artifact_manifest_sha256"] ==
                            digest(path), "producer artifact manifest mismatch",
                            8, "incompatible")
                load_manifest(path)
                records.append(
                    {
                        "path": str(destination / "collect.json"),
                        "sha256": digest(destination / "collect.json"),
                    }
                )
                atomic_json(output / "collection.json", status)
        completed = [
            name
            for name, records in status["scenes"].items()
            if len(records) == args.rounds
        ]
        status["coverage"] = coverage(required, completed)
        status["status"] = status["coverage"]["status"]
        status["partial"] = status["coverage"]["status"] != "pass"
        return status
    except BaseException as error:
        status["reason"] = str(error) or type(error).__name__
        status["error_type"] = type(error).__name__
        raise
    finally:
        completed = [name for name, records in status["scenes"].items()
                     if len(records) == args.rounds]
        status["coverage"] = coverage(required, completed)
        if combined:
            status["producer_coverage"] = coverage(
                manifest["required_scenes"],
                manifest["required_scenes"] if "suite" in completed else [])
        status["partial"] = status["coverage"]["status"] != "pass"
        atomic_json(output / "collection.json", status)


def verified_collection(path, rounds):
    document = read_json(path)
    require(digest(document["manifest"]) == document["manifest_sha256"],
            "collection manifest SHA-256 mismatch", 8, "incompatible")
    manifest = load_manifest(document["manifest"])
    require(document["python"] == manifest["python"],
            "collection Python identity differs from manifest", 8,
            "incompatible")
    combined = document.get("combined", False)
    expected = ["suite"] if combined else manifest["required_scenes"]
    require(document["required_scenes"] == expected,
            "collection required coverage differs from manifest", 6,
            "incomplete")
    require(document.get("rounds") == rounds,
            f"expected {rounds} independent rounds")
    required = document["required_scenes"]
    require(
        document.get("status") == "pass"
        and coverage(required, document["scenes"])["status"] == "pass",
        "collection coverage incomplete",
        6,
        "incomplete",
    )
    identifiers = set()
    evidence_paths = set()
    for name in required:
        records = document["scenes"][name]
        require(len(records) == rounds, f"missing rounds for {name}")
        for record in records:
            require(
                digest(record["path"]) == record["sha256"],
                "collect SHA-256 mismatch",
                8,
                "incompatible",
            )
            measured = read_collect(record["path"])
            if combined:
                require(document["producer_scenes"] ==
                        manifest["required_scenes"],
                        "combined producer coverage incomplete", 6,
                        "incomplete")
                verify_combined(measured["business"], manifest)
                require(measured["business"]["artifact_manifest_sha256"] ==
                        document["manifest_sha256"],
                        "producer artifact manifest mismatch", 8,
                        "incompatible")
                for evidence in measured["business"]["provenance"].values():
                    source = str(Path(evidence["path"]).resolve())
                    require(source not in evidence_paths,
                            "reused scene evidence across producer executions")
                    evidence_paths.add(source)
            identity = measured["collection_id"]
            require(identity not in identifiers, "reused collection_id")
            identifiers.add(identity)
    return document


def establish_suite(args):
    document = verified_collection(args.collection, 5)
    output = new_directory(args.output)
    result = {
        "status": "incomplete",
        "required_scenes": document["required_scenes"],
        "baselines": {},
        "combined": document.get("combined", False),
        "python": document["python"],
        "producer_scenes": document.get("producer_scenes",
                                         document["required_scenes"]),
        "calibration_scope": document.get("calibration_scope", "per-scene"),
    }
    try:
        for name, records in document["scenes"].items():
            destination = output / "baselines" / name / "baseline.json"
            progress(f"establish {name}: five independent rounds")
            establish([record["path"] for record in records],
                      destination, name, False)
            result["baselines"][name] = {
                "path": str(destination),
                "sha256": digest(destination),
            }
        result["status"] = "pass"
        result["collection"] = str(Path(args.collection).resolve())
        return result
    except BaseException as error:
        result["reason"] = str(error) or type(error).__name__
        raise
    finally:
        atomic_json(output / "suite-baseline.json", result)


def compare_suite(args):
    baseline = read_json(args.baseline)
    candidate = verified_collection(args.collection, 3)
    output = new_directory(args.output)
    report = {"status": "incomplete", "scenes": {}}
    try:
        require(baseline.get("python") == candidate.get("python"),
                "baseline/candidate Python identities differ", 8,
                "incompatible")
        if candidate.get("combined", False):
            require(baseline.get("combined") is True and
                    baseline.get("producer_scenes") ==
                    candidate["producer_scenes"],
                    "combined baseline producer coverage differs", 6,
                    "incomplete")
            report["calibration_scope"] = "suite-round"
            report["producer_scenes"] = candidate["producer_scenes"]
            report["producer_coverage"] = candidate["producer_coverage"]
        required = baseline["required_scenes"]
        require(
            baseline["status"] == "pass"
            and set(required) == set(candidate["required_scenes"]),
            "baseline/candidate scene coverage differs",
            6,
            "incomplete",
        )
        require(
            coverage(required, baseline["baselines"])["status"] == "pass",
            "baseline coverage incomplete",
            6,
            "incomplete",
        )
        for name in required:
            record = baseline["baselines"][name]
            require(
                digest(record["path"]) == record["sha256"],
                f"baseline SHA-256 mismatch: {name}",
                8,
                "incompatible",
            )
            result = compare(
                read_baseline(record["path"]),
                [read_collect(item["path"])
                 for item in candidate["scenes"][name]],
                args.enforce,
            )
            atomic_json(output / name / "comparison.json", result)
            report["scenes"][name] = result
        report["coverage"] = coverage(required, report["scenes"])
        verdicts = {item["verdict"] for item in report["scenes"].values()}
        report["verdict"] = (
            "regression"
            if "regression" in verdicts
            else "inconclusive"
            if "inconclusive" in verdicts
            else "pass"
        )
        report["status"] = "pass"
        return report
    except BaseException as error:
        report["reason"] = str(error) or type(error).__name__
        raise
    finally:
        atomic_json(output / "comparison.json", report)
