#!/usr/bin/env python3
"""Exercise synthetic status failures and isolated CPU quota hierarchies."""

import argparse
import json
from pathlib import Path
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parent
FLAGS = [
    "-std=c17",
    "-O0",
    "-fno-lto",
    "-fno-fast-math",
    "-ffp-contract=off",
    "-march=x86-64",
    "-Wall",
    "-Wextra",
    "-Werror",
    "-Wpedantic",
]


def compile_tests(out):
    """Use production code with injected execution only for failure states."""
    sources = [
        "runtime_selftest.c",
        "measure.c",
        "status.c",
        "environment.c",
        "placement.c",
        "hash.c",
        "quota.c",
        "json.c",
    ]
    subprocess.run(
        [
            "/usr/bin/cc",
            *FLAGS,
            "-I",
            str(ROOT),
            "-I",
            str(out),
            *[str(ROOT / name) for name in sources],
            "-pthread",
            "-lm",
            "-o",
            str(out / "runtime-selftest"),
        ],
        check=True,
    )
    objects = [
        str(path) for path in sorted(out.glob("*.c.o"))
        if path.name != "main.c.o"
    ]
    subprocess.run(
        [
            "/usr/bin/cc",
            *FLAGS,
            "-I",
            str(ROOT),
            str(ROOT / "quota_selftest.c"),
            *objects,
            str(out / "kernels.S.o"),
            str(out / "avx2.S.o"),
            "-pthread",
            "-lm",
            "-o",
            str(out / "quota-selftest"),
        ],
        check=True,
    )
    subprocess.run([str(out / "runtime-selftest")], check=True, timeout=10)


def check_result(out, membership, mountinfo, known, quota, threads):
    """Unknown and fractional limits must explicitly exclude multicore."""
    text = subprocess.check_output(
        [str(out / "quota-selftest"), str(membership), str(mountinfo)],
        text=True,
        timeout=5,
    )
    value = json.loads(text)
    assert value["known"] == known, value
    assert value["quota"] == quota, value
    assert value["threads"] == threads, value
    if not known:
        assert "unknown" in value["reason"]
    if threads < 2:
        multicore = [s for s in value["samples"] if s["threads"] > 1]
        assert multicore
        assert all(s["status"] == "unsupported" for s in multicore)
        assert all(s["reason"] for s in multicore)
        assert value["units_ns"]["Up_2"] is None
        assert value["units_ns"]["Up_independent_2"] is None
    return value


def write_limit(directory, v2, amount, period="100000"):
    """Create caller-owned fixture files without touching host cgroups."""
    directory.mkdir(parents=True, exist_ok=True)
    if v2:
        (directory / "cpu.max").write_text(f"{amount} {period}\n")
    else:
        (directory / "cpu.cfs_quota_us").write_text(f"{amount}\n")
        (directory / "cpu.cfs_period_us").write_text(f"{period}\n")


def hierarchy_test(out, temporary, v2):
    """Take the minimum at each readable v1/v2 ancestor, including root."""
    root = temporary / ("v2 space" if v2 else "v1")
    parent = root / "parent"
    leaf = parent / "leaf"
    write_limit(root, v2, "max" if v2 else "-1")
    write_limit(parent, v2, "150000")
    write_limit(leaf, v2, "200000")
    membership = temporary / "membership"
    membership.write_text(
        "0::/parent/leaf\n" if v2 else "2:cpu,cpuacct:/parent/leaf\n0::/other\n"
    )
    mountinfo = temporary / "mountinfo"
    point = str(root).replace(" ", "\\040")
    kind = "cgroup2 cgroup rw" if v2 else "cgroup cgroup rw,cpu,cpuacct"
    mountinfo.write_text(f"1 0 0:1 / {point} rw - {kind}\n")
    check_result(out, membership, mountinfo, True, 1.5, 1)
    write_limit(parent, v2, "400000")
    check_result(out, membership, mountinfo, True, 2, 2)
    write_limit(leaf, v2, "50000")
    check_result(out, membership, mountinfo, True, 0.5, 1)
    write_limit(leaf, v2, "max" if v2 else "-1")
    check_result(out, membership, mountinfo, True, 4, 4)
    write_limit(parent, v2, "bad")
    check_result(out, membership, mountinfo, False, 1, 1)
    write_limit(parent, v2, "400000", "0")
    check_result(out, membership, mountinfo, False, 1, 1)
    write_limit(parent, v2, "400000")
    name = "cpu.max" if v2 else "cpu.cfs_quota_us"
    (parent / name).unlink()
    check_result(out, membership, mountinfo, False, 1, 1)
    write_limit(parent, v2, "400000")
    (root / name).write_text("invalid\n")
    check_result(out, membership, mountinfo, False, 1, 1)
    if v2:
        (root / name).unlink()
        check_result(out, membership, mountinfo, True, 4, 4)
    membership.write_text("0::/missing\n" if v2 else "2:cpu:/missing\n")
    check_result(out, membership, mountinfo, False, 1, 1)
    check_result(out, temporary / "absent", mountinfo, False, 1, 1)
    check_result(out, membership, temporary / "absent", False, 1, 1)


def main():
    """Keep every test artifact under the dedicated build directory."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", required=True, type=Path)
    args = parser.parse_args()
    compile_tests(args.out)
    with tempfile.TemporaryDirectory(prefix="quota-test-", dir=args.out) as tmp:
        for v2 in (False, True):
            hierarchy_test(args.out, Path(tmp), v2)


if __name__ == "__main__":
    main()
