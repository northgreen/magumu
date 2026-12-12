#!/usr/bin/env python3
"""Check correctness, contract, artifact identity and fixed disassembly."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import shutil
import signal
import subprocess
import tempfile
import sys

ROOT = Path(__file__).resolve().parent
EXPECTED = {
    "pm_integer_dep": {"add": 1, "imul": 1, "xor": 1, "shr": 1},
    "pm_integer_ilp": {"add": 7, "imul": 4, "xor": 4, "shr": 4},
    "pm_f32_dep": {"mulss": 1, "addss": 1},
    "pm_f32_ilp": {"mulss": 4, "addss": 7},
    "pm_f64_dep": {"mulsd": 1, "addsd": 1},
    "pm_f64_ilp": {"mulsd": 4, "addsd": 7},
    "pm_scalar": {"addsd": 1, "movsd": 2},
    "pm_sse2": {"addpd": 1, "movupd": 2},
    "pm_avx2": {"vaddpd": 1, "vmovupd": 2, "vzeroupper": 1},
    "pm_branch": {"test": 1, "je": 1, "lea": 1, "add": 1},
    "pm_chase": {"mov": 2, "dec": 1},
    "pm_copy": {"movsd": 2, "cmp": 2, "dec": 1, "jne": 1, "ja": 1},
    "pm_triad": {"movsd": 2, "addsd": 2, "cmp": 2, "dec": 1,
                 "jne": 1, "ja": 1},
    "pm_atomic": {"lock": 1},
    "pm_message": {"pause": 1, "cmp": 2, "cmpl": 1},
}


def execute(binary, *args, expected=0):
    """Require strict JSON and the specified process exit code."""
    result = subprocess.run(
        [str(binary), *args], capture_output=True, text=True, timeout=135
    )
    details = (args, result.returncode, result.stderr)
    assert result.returncode == expected, details
    value = json.loads(result.stdout)
    assert value["exit_code"] == expected
    assert value["schema_version"] == 1
    assert value["identity"]["stability"] == "experimental"
    if expected == 0:
        assert set(value["identity"]["unit_members"]["Us"])
    try:
        import jsonschema

        schema = json.loads((ROOT / "schema.json").read_text())
        jsonschema.validate(value, schema)
    except ImportError:
        pass
    return value


def disassemble(out):
    """Validate every kernel's arithmetic op counts and SIMD isolation."""
    text = subprocess.check_output(
        [
            "/usr/bin/objdump",
            "-d",
            "--no-show-raw-insn",
            "-j",
            ".pm_kernels",
            str(out / "perf-meter"),
        ],
        text=True,
    )
    functions = {}
    details = {}
    current = None
    for line in text.splitlines():
        match = re.search(r"<([^>]+)>:$", line)
        if match:
            current = match[1]
            functions[current] = []
            details[current] = []
            continue
        instruction = re.match(r"\s*[0-9a-f]+:\s+([a-z0-9]+)", line)
        if current and instruction:
            functions[current].append(instruction[1])
            details[current].append(line)
    assert set(EXPECTED) == set(functions)
    for name, counts in EXPECTED.items():
        ops = functions[name]
        for op, count in counts.items():
            assert ops.count(op) == count, (name, op, ops)
        assert "ret" in ops
        assert not any(op.startswith("call") for op in ops)
        if name != "pm_avx2":
            assert not any(op.startswith("v") for op in ops)
    for name, threshold in (("pm_copy", "4000"), ("pm_triad", "2aaa")):
        code = "\n".join(details[name])
        assert re.search(r"mov\s+\$0x40,%r8d", code), name
        assert re.search(r"cmp\s+\$0x" + threshold + r",%r[dc]x", code)
        start = re.search(r"([0-9a-f]+):\s+xor\s+%rax,%rax", code)
        assert start, name
        target = r"jne\s+" + start.group(1) + r"\s"
        assert re.search(target, code), (name, code)
    metadata = json.loads((out / "build-metadata.json").read_text())
    for field, path in [
        ("binary_sha256", "perf-meter"),
        ("manifest_sha256", "manifest.json"),
        ("kernel_code_sha256", "kernel-code.bin"),
    ]:
        actual = hashlib.sha256((out / path).read_bytes()).hexdigest()
        assert metadata[field] == actual
    (out / "disassembly-check.json").write_text(
        json.dumps(
            {
                "status": "pass",
                "kernels": sorted(functions),
                "kernel_code_sha256": metadata["kernel_code_sha256"],
                "stability": "experimental",
            },
            indent=2,
        )
        + "\n"
    )


def contract(out):
    """Verify deterministic work identities and full correctness catalogs."""
    binary = out / "perf-meter"
    first = execute(binary, "describe", "--threads", "2")
    standard_contract(first)
    second = execute(binary, "describe", "--threads", "2")
    members = first["identity"]["unit_members"]
    assert members["Us"] == ["Ui", "Uf", "Uv", "Uc", "Um"]
    assert members["Up_1"] == ["parallel.total.1"]
    assert members["Up_independent_1"] == ["parallel.independent.1"]
    assert "vector.avx2" not in members["Uv"]
    for key in ("identity", "configuration", "samples", "units_ns", "manifest"):
        assert first[key] == second[key], key
    assert (
        first["identity"]["binary_sha256"]
        == hashlib.sha256(binary.read_bytes()).hexdigest()
    )
    for profile in ("quick", "extended"):
        value = execute(binary, "verify", "--profile", profile,
                        "--threads", "2")
        assert value["status"] == "pass"
        for sample in value["samples"]:
            assert sample["status"] in ("pass", "unsupported")
            assert sample["raw_ns"] == sample["raw_batch_ns"] == []
            assert sample["median_ns"] is None
            if sample["status"] == "pass":
                assert sample["correctness"] is True
        assert all(v is None for v in value["units_ns"].values())
    for args in [
        (),
        ("invalid",),
        ("verify", "--threads", "0"),
        ("verify", "--threads", "129"),
        ("measure", "--profile", "quick", "--profile", "extended"),
    ]:
        value = execute(binary, *args, expected=2)
        assert value["status"] == "error"
    path = out / "selftest-result.json"
    value = execute(binary, "describe", "--output", str(path))
    assert value == json.loads(path.read_text())
    execute(binary, "describe", "--output", str(out / "absent" / "x"),
            expected=7)


def tampering(out):
    """Prove runtime verification rejects altered reference artifacts."""
    with tempfile.TemporaryDirectory(prefix="meter-integrity-", dir=out) as tmp:
        directory = Path(tmp)
        for name in ("perf-meter", "perf-meter.sha256", "manifest.json"):
            shutil.copy2(out / name, directory / name)
        manifest = directory / "manifest.json"
        original = manifest.read_bytes()
        manifest.write_bytes(original + b" ")
        execute(directory / "perf-meter", "verify", expected=4)
        manifest.write_bytes(original)
        with (directory / "perf-meter").open("ab") as binary:
            binary.write(b"changed reference identity")
        execute(directory / "perf-meter", "verify", expected=4)


def cancellation(out):
    """Cancel active verification and require a complete joined shutdown."""
    process = subprocess.Popen(
        [str(out / "perf-meter"), "verify", "--profile", "extended",
         "--threads", "2"],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    assert process.stderr.readline()
    process.send_signal(signal.SIGINT)
    stdout, _ = process.communicate(timeout=10)
    assert process.returncode == 130
    value = json.loads(stdout)
    assert value["status"] == "incomplete"
    assert value["environment"]["state_restored"]


def line_width():
    """Keep source and test lines within the repository's 80-column rule."""
    for path in ROOT.iterdir():
        if path.suffix not in (".c", ".h", ".S", ".py"):
            continue
        for number, line in enumerate(path.read_text().splitlines(), 1):
            assert len(line) <= 80, (path.name, number, len(line))


def kernel_properties(out):
    """Check varied positive lengths and inputs against portable oracles."""
    executable = out / "kernel-selftest"
    subprocess.run([
        "/usr/bin/cc", "-std=c17", "-O0", "-fno-lto", "-fno-fast-math",
        "-march=x86-64", "-Wall", "-Wextra", "-Werror", "-Wpedantic",
        "-I", str(ROOT), str(ROOT / "kernel_selftest.c"),
        "-ffp-contract=off", str(ROOT / "floating.c"),
        str(out / "kernels.S.o"), str(out / "avx2.S.o"),
        "-o", str(executable)], check=True)
    described = execute(out / "perf-meter", "describe", "--threads", "2")
    arguments = [str(executable)]
    if described["environment"]["capabilities"]["avx2"]:
        arguments.append("avx2")
    subprocess.run(arguments, check=True, timeout=10)


def standard_contract(described):
    """Versioned workload counts include every internal scan and operation."""
    manifest = described["manifest"]
    identity = described["identity"]
    assert identity["unit_revision"] == manifest["unit_revision"]
    assert manifest["memory_small_sweeps"] == 64
    assert manifest["memory_small_limit_bytes"] == 262144
    assert manifest["parallel_standard_steps"] == 1048576
    for sample in described["samples"]:
        identifier = sample["id"]
        size = sample["working_set_bytes"]
        if identifier.startswith(("memory.copy.", "memory.triad.")):
            sweeps = 64 if size <= 262144 else 1
            width = 16 if identifier.startswith("memory.copy.") else 24
            assert sample["standard_rounds"] == sweeps
            assert sample["work_units"] == size // width * sweeps
            assert sample["logical_bytes"] == size * sweeps
        if sample["group"] == "parallel":
            factor = 1 if sample["mode"] == "fixed_total" else sample["threads"]
            assert sample["work_units"] == 1048576 * 4 * factor


def main():
    """Run no performance sampling; the coordinator owns serial measure."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--disassemble-only", action="store_true")
    args = parser.parse_args()
    disassemble(args.out)
    if not args.disassemble_only:
        line_width()
        contract(args.out)
        tampering(args.out)
        cancellation(args.out)
        kernel_properties(args.out)
        subprocess.run([
            sys.executable, "-B", str(ROOT / "selftest_runtime.py"),
            "--out", str(args.out)], check=True, timeout=30)
    print("selftest passed (no measure performed)", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
