"""Command line assembly for explicit learn and enforce workflows."""

import argparse
import json
import math
import signal
import sys
import threading
from pathlib import Path

from .collection import collect
from .comparison import compare, establish, read_baseline, read_collect
from .storage import Failure, atomic_json, loads, require


class Parser(argparse.ArgumentParser):
    def error(self, message):
        raise Failure(message, 2)


def positive(value):
    try:
        result = float(value)
    except ValueError as error:
        raise argparse.ArgumentTypeError("expected positive seconds") from error
    if not math.isfinite(result) or result <= 0:
        raise argparse.ArgumentTypeError("expected finite positive seconds")
    return result


def argv_array(value):
    try:
        result = loads(value)
    except Failure as error:
        raise Failure(str(error), 2) from error
    require(
        isinstance(result, list)
        and result
        and all(isinstance(x, str) and x and "\0" not in x for x in result),
        "--scenario-command expects a nonempty JSON argv array",
        2,
    )
    return result


def parser():
    root = Parser(description="Independent reference-meter performance runner")
    commands = root.add_subparsers(dest="command", required=True)
    sampling = commands.add_parser("collect", help="collect one valid round")
    sampling.add_argument("--meter", required=True)
    sampling.add_argument("--binary")
    source = sampling.add_mutually_exclusive_group()
    source.add_argument("--scenario-command", type=argv_array)
    source.add_argument("--scenario-result")
    sampling.add_argument("--output", required=True)
    sampling.add_argument("--threads", type=int)
    sampling.add_argument("--meter-profile",
                          choices=("quick", "extended", "stable", "cpu-single"),
                          default="quick")
    sampling.add_argument("--meter-pin", choices=("none", "physical"),
                          default="none")
    sampling.add_argument("--meter-batch-ms", type=int)
    sampling.add_argument("--meter-warmup-ms", type=int)
    sampling.add_argument("--retries", type=int, choices=range(3), default=2)
    sampling.add_argument("--meter-timeout", type=positive, default=180)
    sampling.add_argument("--scenario-timeout", type=positive, default=120)
    learning = commands.add_parser(
        "learn",
        aliases=["baseline"],
        help="explicitly establish a five-run baseline",
    )
    learning.add_argument("--collect", "--collects", nargs="+", required=True)
    learning.add_argument("--output", required=True)
    learning.add_argument("--name")
    learning.add_argument("--update", action="store_true")
    for name in ("compare", "enforce"):
        comparison = commands.add_parser(name)
        comparison.add_argument("--baseline", required=True)
        comparison.add_argument("--candidate", nargs="+", required=True)
        comparison.add_argument("--output")
        comparison.add_argument("--enforce", action="store_true")
    return root


def execute(args):
    if args.command == "collect":
        require(
            args.binary or args.scenario_command or args.scenario_result,
            "collect requires --binary or a scenario source",
            2,
        )
        require(
            args.threads is None or args.threads > 0,
            "--threads must be positive",
            2,
        )
        return collect(args), 0
    if args.command in ("learn", "baseline"):
        output = Path(args.output)
        if output.suffix != ".json":
            output = output / "baseline.json"
        result = establish(args.collect, output, args.name, args.update)
        return {
            "schema_version": 1,
            "status": "pass",
            "verdict": "pass",
            "mode": "learn",
            "baseline": str(output.resolve()),
            "name": result["name"],
            "valid_collects": 5,
        }, 0
    baseline = read_baseline(args.baseline)
    candidates = [read_collect(path) for path in args.candidate]
    enforced = args.enforce or args.command == "enforce"
    result = compare(baseline, candidates, enforced)
    code = 0
    if enforced and result["verdict"] == "regression":
        code = 1
    elif enforced and result["verdict"] == "inconclusive":
        code = 5
    return result, code


def execute_main(argv=None):
    args = None
    try:
        args = parser().parse_args(argv)
        result, code = execute(args)
    except KeyboardInterrupt:
        result, code = (
            {"schema_version": 1, "status": "error", "reason": "cancelled"},
            130,
        )
    except Failure as error:
        result, code = (
            {"schema_version": 1, "status": error.status, "reason": str(error)},
            error.code,
        )
    except (
        OSError,
        ValueError,
        TypeError,
        KeyError,
        AttributeError,
        OverflowError,
        RecursionError,
    ) as error:
        result, code = (
            {
                "schema_version": 1,
                "status": "error",
                "reason": f"invalid input or system failure: {error}",
            },
            7,
        )
    if args and args.command in ("compare", "enforce") and args.output:
        try:
            destination = Path(args.output).resolve()
            baseline = Path(args.baseline).resolve()
            if baseline.is_dir():
                baseline = baseline / "baseline.json"
            require(
                destination != baseline,
                "report output must differ from read-only baseline",
                2,
            )
            atomic_json(destination, result)
        except (OSError, Failure) as error:
            print(f"error: {error}", file=sys.stderr)
            return error.code if isinstance(error, Failure) else 7
    if code:
        print(
            f"error: {result.get('reason', result.get('verdict'))}",
            file=sys.stderr,
        )
    print(json.dumps(result, allow_nan=False, sort_keys=True))
    return code


def interrupt(signum, frame):
    raise KeyboardInterrupt


def main(argv=None):
    if threading.current_thread() is not threading.main_thread():
        return execute_main(argv)
    previous = signal.signal(signal.SIGTERM, interrupt)
    try:
        return execute_main(argv)
    finally:
        signal.signal(signal.SIGTERM, previous)
