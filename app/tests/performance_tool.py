"""A real process.exec child: bounded wait, deterministic output, monotonic markers."""

import argparse
import json
import random
import sys
import time
from pathlib import Path


def generate(root, seed, size=262144):
    root.mkdir(parents=True, exist_ok=True)
    randomizer = random.Random(seed)
    alphabet = "abcdefghijklmnopqrstuvwxyz0123456789"
    text = "".join(randomizer.choices(alphabet, k=size))
    path = root / "payload.txt"
    path.write_text(text, encoding="ascii")
    return path


def run(args):
    if args.wait < 0 or not 0 <= args.size <= 262144:
        raise ValueError(
            "wait must be nonnegative and size within process.exec's 262144-byte capture limit"
        )
    record = {
        "call_id": args.call,
        "process_start_ns": time.monotonic_ns(),
        "requested_wait_ms": args.wait * 1000,
        "output_bytes": args.size,
    }
    record["wait_start_ns"] = time.monotonic_ns()
    time.sleep(args.wait)
    record["wait_end_ns"] = time.monotonic_ns()
    data = Path(args.payload).read_bytes()[: args.size]
    record["output_start_ns"] = time.monotonic_ns()
    sys.stdout.buffer.write(data)
    sys.stdout.buffer.flush()
    record["output_flushed_ns"] = time.monotonic_ns()
    # This marks completed pipe write/flush, not host consumption or child waitpid.
    Path(args.event).write_text(json.dumps(record), encoding="utf-8")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--payload", required=True)
    parser.add_argument("--event", required=True)
    parser.add_argument("--call", required=True)
    parser.add_argument("--wait", type=float, default=0)
    parser.add_argument("--size", type=int, default=256)
    run(parser.parse_args())


if __name__ == "__main__":
    main()
