"""Command parsing for build, collect, establish and compare phases."""

import argparse
import json
import signal
import subprocess
import sys
from pathlib import Path

from performance_baseline.storage import Failure, require

from .building import build
from .contracts import REGISTRY
from .measurement import collect, compare_suite, establish_suite
from .producing import produce
from .timeouts import SCENE_LIMIT


def parser():
    root = argparse.ArgumentParser(description=__doc__)
    commands = root.add_subparsers(dest="command", required=True)
    compile_command = commands.add_parser("build")
    compile_command.add_argument("--output", required=True)
    compile_command.add_argument(
        "--source", type=Path, default=Path(__file__).resolve().parents[2]
    )
    compile_command.add_argument("--registry", type=Path, default=REGISTRY)
    compile_command.add_argument("--build-profile", default="dev")
    compile_command.set_defaults(execute=build)
    sampling = commands.add_parser("collect")
    sampling.add_argument("--manifest", required=True)
    sampling.add_argument("--meter", required=True)
    sampling.add_argument("--output", required=True)
    sampling.add_argument(
        "--profile", choices=("cpu-single", "stable"), default="cpu-single"
    )
    sampling.add_argument("--rounds", type=int, choices=(5, 3), default=5)
    sampling.add_argument("--samples", type=int, default=100)
    sampling.add_argument("--threads", type=int, default=1)
    sampling.add_argument(
        "--meter-pin", choices=("none", "physical"), default="physical"
    )
    sampling.add_argument("--meter-batch-ms", type=int)
    sampling.add_argument("--meter-warmup-ms", type=int)
    sampling.add_argument("--scene", action="append")
    sampling.add_argument("--combined", action="store_true")
    sampling.add_argument(
        "--scene-timeout",
        type=float,
        help="override each registry scene budget (seconds)",
    )
    sampling.add_argument("--retries", type=int, choices=range(3), default=2)
    sampling.add_argument("--meter-timeout", type=float, default=180)
    sampling.add_argument(
        "--scenario-timeout",
        type=float,
        help="override one serial producer attempt (seconds)",
    )
    sampling.add_argument(
        "--round-timeout",
        type=float,
        help="override all attempts and calibration (seconds)",
    )
    sampling.set_defaults(execute=collect)
    producing = commands.add_parser("produce")
    producing.add_argument("--manifest", required=True)
    producing.add_argument("--output", required=True)
    producing.add_argument("--samples", type=int, default=100)
    producing.add_argument("--scene")
    producing.add_argument("--scene-timeout", type=float)
    producing.add_argument("--manifest-sha256", help=argparse.SUPPRESS)
    producing.set_defaults(execute=produce)
    learning = commands.add_parser("establish")
    learning.add_argument("--collection", required=True)
    learning.add_argument("--output", required=True)
    learning.set_defaults(execute=establish_suite)
    comparing = commands.add_parser("compare")
    comparing.add_argument("--baseline", required=True)
    comparing.add_argument("--collection", required=True)
    comparing.add_argument("--output", required=True)
    comparing.add_argument("--enforce", action="store_true")
    comparing.set_defaults(execute=compare_suite)
    return root


def execute(argv):
    args = parser().parse_args(argv)
    if args.command in ("collect", "produce"):
        require(100 <= args.samples <= 1000, "samples must be in 100..1000", 2)
        require(
            args.scene_timeout is None or 0 < args.scene_timeout <= SCENE_LIMIT,
            f"scene timeout must be in (0, {SCENE_LIMIT}] seconds",
            2,
        )
    if args.command == "collect":
        require(args.threads is None or args.threads > 0, "threads must be positive", 2)
        for name in ("meter_timeout", "scenario_timeout", "round_timeout"):
            value = getattr(args, name)
            require(
                value is None or 0 < value < float("inf"),
                "timeouts must be finite and positive",
                2,
            )
    result = args.execute(args)
    code = 0 if result.get("status") == "pass" else 6
    if args.command == "produce" and result.get("status") != "pass":
        code = 4
    if args.command == "compare" and args.enforce:
        code = {"pass": 0, "regression": 1, "inconclusive": 5}.get(
            result.get("verdict"), 6
        )
    print(json.dumps(result, allow_nan=False, sort_keys=True))
    return code


def interrupted(_signum, _frame):
    raise KeyboardInterrupt


def main(argv=None):
    previous = signal.signal(signal.SIGTERM, interrupted)
    try:
        return execute(argv)
    except KeyboardInterrupt:
        print("suite: cancelled; evidence retained", file=sys.stderr)
        return 130
    except (
        Failure,
        OSError,
        ValueError,
        KeyError,
        TypeError,
        subprocess.TimeoutExpired,
    ) as error:
        print(
            json.dumps(
                {
                    "status": "error",
                    "reason": str(error),
                    "error_type": type(error).__name__,
                }
            )
        )
        return error.code if isinstance(error, Failure) else 7
    finally:
        signal.signal(signal.SIGTERM, previous)
