#!/usr/bin/env python3
"""Build the independent 2026 learn meter with a closed flag set."""

import argparse
import hashlib
import json
from pathlib import Path
import platform
import subprocess
import sys

ROOT = Path(__file__).resolve().parent
ENV = {"PATH": "/usr/bin:/bin", "LC_ALL": "C"}
CFLAGS = [
    "-std=c17",
    "-O0",
    "-g0",
    "-fno-lto",
    "-fno-fast-math",
    "-fno-tree-vectorize",
    "-fno-omit-frame-pointer",
    "-fno-ident",
    "-fPIE",
    "-march=x86-64",
    "-mtune=generic",
    "-mno-avx",
    "-ffp-contract=off",
    "-Wall",
    "-Wextra",
    "-Werror",
    "-Wpedantic",
    "-Wformat=2",
    "-Wshadow",
    "-Wconversion",
    "-pthread",
]
LDFLAGS = [
    "-fno-lto",
    "-pie",
    "-Wl,-z,relro,-z,now,-z,noexecstack",
    "-Wl,--build-id=sha1",
    "-pthread",
    "-lm",
]
SOURCES = [
    "main.c",
    "hash.c",
    "environment.c",
    "placement.c",
    "quota.c",
    "floating.c",
    "status.c",
    "data.c",
    "work.c",
    "pool.c",
    "measure.c",
    "json.c",
    "json_environment.c",
    "report.c",
]


def invoke(args, **kwargs):
    """Every tool uses the same clean environment and failure propagation."""
    return subprocess.run(args, env=ENV, check=True, **kwargs)


def digest(data):
    """Return a standard lowercase SHA-256 identity."""
    return hashlib.sha256(data).hexdigest()


def version(tool):
    """Record tool versions rather than relying on ambient executable names."""
    return invoke(
        [tool, "--version"], capture_output=True, text=True
    ).stdout.splitlines()[0]


def snapshot(out):
    """Copy the exact package sources and hash paths plus file contents."""
    identity = hashlib.sha256()
    for path in sorted(ROOT.iterdir()):
        if not path.is_file() or path.name.startswith("."):
            continue
        data = path.read_bytes()
        identity.update(path.name.encode() + b"\0" + data)
        (out / "source" / path.name).write_bytes(data)
    return identity.hexdigest()


def build(out):
    """Generate manifest-backed C declarations and link native-only runtime."""
    if platform.system() != "Linux" or platform.machine() != "x86_64":
        raise RuntimeError("platform_unsupported: Linux x86-64 required")
    if out == ROOT or ROOT in out.parents:
        raise RuntimeError("OUT must be outside the package source tree")
    out.mkdir(parents=True, exist_ok=True)
    (out / "source").mkdir(exist_ok=True)
    source_hash = snapshot(out)
    manifest_bytes = (ROOT / "manifest.json").read_bytes()
    manifest = json.loads(manifest_bytes)
    (out / "manifest.json").write_bytes(manifest_bytes)
    declarations = []
    for row in manifest["workloads"]:
        values = [
            json.dumps(value)
            if index in (0, 1, 7)
            else str(value).lower()
            if isinstance(value, bool)
            else str(value)
            for index, value in enumerate(row)
        ]
        declarations.append("{" + ", ".join(values) + "},")
    (out / "workloads.inc").write_text("\n".join(declarations) + "\n")
    cc = "/usr/bin/cc"
    metadata = {
        "source_sha256": source_hash,
        "compiler": version(cc),
        "assembler": version("/usr/bin/as"),
        "linker": version("/usr/bin/ld"),
        "cflags": CFLAGS,
        "ldflags": LDFLAGS,
        "abi": "System V AMD64",
        "pie": True,
        "lto": False,
        "fast_math": False,
        "framework_optimization": "O0",
        "kernel_isa": "x86-64/SSE2+AVX2",
    }
    for name in ("kernels.S", "avx2.S"):
        invoke(
            [
                cc,
                "-c",
                "-g0",
                "-fno-lto",
                "-march=x86-64",
                "-o",
                str(out / (name + ".o")),
                str(ROOT / name),
            ]
        )
    header = {
        "PM_SUITE_REVISION": manifest["suite_revision"],
        "PM_SAMPLING_REVISION": manifest["sampling"]["protocol_revision"],
        "PM_KERNEL_REVISION": manifest["kernel_revision"],
        "PM_UNIT_REVISION": manifest["unit_revision"],
        "PM_MANIFEST_SHA256": digest(manifest_bytes),
        "PM_BUILD_JSON": json.dumps(metadata, sort_keys=True),
    }
    definitions = [
        f"#define {key} {json.dumps(value)}" for key, value in header.items()
    ]
    for name, value in manifest["sampling"]["constants"].items():
        definitions.append(f"#define PM_{name.upper()} {value}ULL")
    manifest_text = json.dumps(manifest, separators=(",", ":"))
    chunks = [json.dumps(manifest_text[i:i + 1024])
              for i in range(0, len(manifest_text), 1024)]
    definitions.append("#define PM_MANIFEST_JSON {" + ",".join(chunks) + "}")
    (out / "build_identity.h").write_text("\n".join(definitions) + "\n")
    objects = []
    for name in SOURCES:
        obj = out / (name + ".o")
        invoke(
            [
                cc,
                *CFLAGS,
                "-I",
                str(out),
                "-I",
                str(ROOT),
                "-c",
                str(ROOT / name),
                "-o",
                str(obj),
            ]
        )
        objects.append(str(obj))
    executable = out / "perf-meter"
    invoke(
        [
            cc,
            *objects,
            str(out / "kernels.S.o"),
            str(out / "avx2.S.o"),
            *LDFLAGS,
            "-o",
            str(executable),
        ]
    )
    invoke(
        [
            "/usr/bin/objcopy",
            "--dump-section",
            f".pm_kernels={out / 'kernel-code.bin'}",
            str(executable),
        ]
    )
    disassembly = invoke(
        ["/usr/bin/objdump", "-d", "-j", ".pm_kernels", str(executable)],
        capture_output=True,
    ).stdout
    (out / "disassembly.txt").write_bytes(disassembly)
    binary_hash = digest(executable.read_bytes())
    (out / "perf-meter.sha256").write_text(binary_hash + "\n")
    kernel_hash = digest((out / "kernel-code.bin").read_bytes())
    metadata.update(
        {
            "manifest_sha256": digest(manifest_bytes),
            "binary_sha256": binary_hash,
            "kernel_code_sha256": kernel_hash,
            "stability": "experimental",
        }
    )
    (out / "build-metadata.json").write_text(
        json.dumps(metadata, indent=2, sort_keys=True) + "\n"
    )
    print(f"built {executable} (experimental)", file=sys.stderr)


def main():
    """Fail explicitly on tool errors and unsupported build platforms."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", required=True, type=Path)
    args = parser.parse_args()
    try:
        build(args.out.resolve())
    except (OSError, RuntimeError, subprocess.CalledProcessError) as error:
        print(f"build failed: {error}", file=sys.stderr)
        return 3 if "platform_unsupported" in str(error) else 7
    return 0


if __name__ == "__main__":
    sys.exit(main())
