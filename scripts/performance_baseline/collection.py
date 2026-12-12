"""Serial calibration and scenario execution with process-group cleanup."""

import subprocess
import sys
import time
import uuid
from pathlib import Path

from .contracts import calibration, meter
from .processes import run_owned
from .scenarios import business
from .storage import Failure, atomic_json, read_json, require, sha256

EXIT_STATUS = {
    4: "error",
    5: "environment_unstable",
    6: "incomplete",
    8: "incompatible",
}


def progress(message):
    print(message, file=sys.stderr, flush=True)


def run_command(argv, output, timeout):
    """Use owned log files so inherited pipes cannot delay cancellation."""
    progress(f"waiting: {argv[0]} (timeout {timeout:g}s)")
    with (
        open(str(output) + ".stdout", "wb") as stdout,
        open(str(output) + ".stderr", "wb") as stderr,
    ):
        try:
            code = run_owned(argv, stdout, stderr, timeout)
        except subprocess.TimeoutExpired as error:
            raise Failure(
                "subprocess exceeded time budget", 6, "incomplete"
            ) from error
    if code:
        mapped = code if code in (4, 5, 6, 8, 130) else 7
        raise Failure(
            f"subprocess exited {code}; see {output}.stderr",
            mapped,
            EXIT_STATUS.get(mapped, "error"),
        )
    require(Path(output).is_file(), f"producer did not write {output}")


def measure(args, output):
    argv = [
        str(Path(args.meter).resolve()),
        "measure",
        "--profile",
        getattr(args, "meter_profile", "quick"),
        "--output",
        str(output),
    ]
    if args.threads is not None:
        argv.extend(["--threads", str(args.threads)])
    pin = getattr(args, "meter_pin", "none")
    if pin != "none":
        argv.extend(["--pin", pin])
    for name in ("batch", "warmup"):
        value = getattr(args, f"meter_{name}_ms", None)
        if value is not None:
            argv.extend([f"--{name}-ms", str(value)])
    run_command(argv, output, args.meter_timeout)
    result = meter(read_json(output))
    require(
        result["identity"]["binary_sha256"] == sha256(args.meter),
        "meter binary SHA-256 disagrees with executable",
        8,
        "incompatible",
    )
    require(
        result["configuration"]["profile"]
        == getattr(args, "meter_profile", "quick"),
        "meter returned a different profile",
        8,
        "incompatible",
    )
    if args.threads is not None:
        require(
            result["configuration"]["threads"] == args.threads,
            "meter returned a different thread count",
            8,
            "incompatible",
        )
    return result


def scenario(args, output):
    if args.scenario_result:
        result = read_json(args.scenario_result)
        atomic_json(output, result)
    else:
        argv = args.scenario_command
        if argv is None:
            producer = Path(__file__).resolve().parents[1]
            argv = [
                sys.executable,
                str(producer / "performance_scenarios.py"),
                "--binary",
                str(Path(args.binary).resolve()),
            ]
        run_command(
            [*argv, "--output", str(output)], output, args.scenario_timeout
        )
        result = read_json(output)
    result = business(result)
    if args.binary:
        require(
            result["binary_sha256"] == sha256(args.binary),
            "business binary SHA-256 disagrees with executable",
            8,
            "incompatible",
        )
    return result


def collect_attempt(args, directory):
    directory.mkdir()
    progress("collect: reference before")
    before = measure(args, directory / "before.json")
    progress("collect: business scenario")
    measured = scenario(args, directory / "business.json")
    progress("collect: reference after")
    after = measure(args, directory / "after.json")
    require(
        sha256(args.meter) == before["identity"]["binary_sha256"],
        "meter executable changed during collection",
        8,
        "incompatible",
    )
    result = calibration(before, after, measured)
    return {
        "before": before,
        "after": after,
        "business": measured,
        "calibration": result,
    }


def collect(args):
    directory = Path(args.output).resolve()
    directory.mkdir(parents=True, exist_ok=True)
    require(
        not (directory / "collect.json").exists(),
        "collect output already exists; choose an independent directory",
        2,
    )
    result = {
        "schema_version": 1,
        "kind": "collect",
        "status": "error",
        "collection_id": uuid.uuid4().hex,
        "created_ns": time.time_ns(),
        "attempts": [],
    }
    for index in range(args.retries + 1):
        attempt = directory / f"attempt-{index + 1}-{uuid.uuid4().hex[:8]}"
        try:
            data = collect_attempt(args, attempt)
            result.update(data)
            result["references"] = {
                name: {
                    "path": str(
                        (attempt / f"{name}.json").relative_to(directory)
                    ),
                    "sha256": sha256(attempt / f"{name}.json"),
                }
                for name in ("before", "after", "business")
            }
            result["status"] = "pass"
            result.pop("reason", None)
            result.pop("code", None)
            result["attempts"].append({"status": "pass"})
            atomic_json(directory / "collect.json", result)
            return result
        except (Failure, OSError, KeyboardInterrupt) as error:
            if isinstance(error, Failure):
                failure = error
            elif isinstance(error, KeyboardInterrupt):
                failure = Failure("collection cancelled", 130)
            else:
                failure = Failure(str(error))
            result["status"] = failure.status
            result["reason"] = str(failure)
            result["code"] = failure.code
            result["attempts"].append(
                {
                    "status": failure.status,
                    "reason": str(failure),
                    "code": failure.code,
                    "directory": attempt.name,
                }
            )
            atomic_json(directory / "collect.json", result)
            if failure.code != 5 or index == args.retries:
                raise failure
            progress(
                f"collect: unstable reference, retry {index + 1}/{args.retries}"
            )
    raise Failure("collection exhausted attempts", 5, "environment_unstable")
