"""Compile once and assemble self-contained, hashed measurement inputs."""

import json
import shutil
import subprocess
from pathlib import Path

from performance_baseline.storage import atomic_json, require

from .contracts import (
    REGISTRY,
    SUITE_REVISION,
    digest,
    new_directory,
    python_identity,
    registry,
    verify_python,
)
from .execution import progress, run


def cargo_executable(output, target, kind, *, cwd=None):
    """Select exactly one Cargo compiler-artifact, never a guessed deps path."""
    matches = set()
    for line in output.splitlines():
        try:
            item = json.loads(line)
        except ValueError:
            continue
        if (
            item.get("reason") == "compiler-artifact"
            and item.get("target", {}).get("name") == target
            and (
                kind in item["target"]["kind"]
                or kind == "lib"
                and item.get("profile", {}).get("test")
            )
            and item.get("executable")
        ):
            matches.add(item["executable"])
    require(
        len(matches) == 1, f"expected one Cargo executable for {target}, got {matches}"
    )
    return ((cwd or Path.cwd()) / matches.pop()).resolve(strict=True)


def freeze(source, output, relative, artifacts, key):
    destination = output / relative
    destination.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(source, destination)
    artifacts[key] = {"path": str(relative), "sha256": digest(destination)}
    return destination


def compile_target(root, output, package, target, kind, profile, features=()):
    argv = [
        "cargo",
        "test" if kind in ("test", "lib") else "build",
        "--manifest-path",
        str(root / "Cargo.toml"),
        "-p",
        package,
        *(
            ["--lib"]
            if kind == "lib"
            else ["--test" if kind == "test" else "--bin", target]
        ),
        "--profile",
        profile,
        "--message-format=json",
    ]
    if kind in ("test", "lib"):
        argv.append("--no-run")
    if features:
        argv += ["--features", ",".join(features)]
    text = run(argv, output / "logs" / f"{package}-{target}.jsonl", cwd=root)
    return cargo_executable(text, target, kind, cwd=root)


def freeze_scripts(root, output, artifacts):
    """Capture imports and PTY fixture modules using their original layout."""
    roots = [root / "scripts", root / "packages/app/tests"]
    for directory in roots:
        for source in sorted(directory.rglob("*.py")):
            relative = source.relative_to(root)
            freeze(
                source,
                output,
                Path("frozen") / relative,
                artifacts,
                f"source-{len(artifacts)}",
            )
    freeze(REGISTRY, output, Path("frozen/registry.json"), artifacts, "registry")


def source_identity(root, output):
    """Persist exact source digests together with Git tree and dirty diff."""

    def git(*args):
        return subprocess.check_output(["git", "-C", str(root), *args])

    paths = git("ls-files", "-co", "--exclude-standard", "-z").split(b"\0")
    sources = []
    for name in sorted(set(paths)):
        if not name:
            continue
        path = root / name.decode()
        if path.is_file():
            sources.append({"path": name.decode(), "sha256": digest(path)})
    (output / "source.diff").write_bytes(git("diff", "HEAD", "--binary"))
    atomic_json(output / "sources.json", sources)
    return {
        "head": git("rev-parse", "HEAD").decode().strip(),
        "tree": git("rev-parse", "HEAD^{tree}").decode().strip(),
        "sources_sha256": digest(output / "sources.json"),
        "diff_sha256": digest(output / "source.diff"),
    }


def build_probes(root, output, scenes, profile, artifacts):
    for scene in scenes:
        if "package" not in scene:
            continue
        source = compile_target(
            root,
            output,
            scene["package"],
            scene["target"],
            scene.get("kind", "test"),
            profile,
            scene.get("features", []),
        )
        key = f"probe-{scene['id']}"
        probe = freeze(source, output, Path("frozen/bin") / key, artifacts, key)
        listing = run([probe, "--list"], output / "logs" / f"{key}-list")
        require(
            f"{scene['filter']}: test" in listing.splitlines(),
            f"filter absent from {scene['id']}: {scene['filter']}",
        )


def freeze_meter(root, output, artifacts):
    meter_out = output / "frozen/meter"
    run(
        ["make", "-C", root / "packages/perf-meter", f"OUT={meter_out}"],
        output / "logs/meter-build",
    )
    require((meter_out / "perf-meter").is_file(), "meter build missing")
    for source in sorted(meter_out.rglob("*")):
        if source.is_file():
            relative = source.relative_to(output)
            key = (
                "meter"
                if source.name == "perf-meter"
                else (f"meter-sidecar-{len(artifacts)}")
            )
            artifacts[key] = {"path": str(relative), "sha256": digest(source)}


def build(args):
    root = Path(args.source).resolve(strict=True)
    scenes = registry(args.registry)["scenes"]
    output = new_directory(args.output)
    artifacts = {}
    status = {"status": "incomplete", "stage": "build"}
    try:
        python = python_identity()
        identity = source_identity(root, output)
        freeze_scripts(root, output, artifacts)
        freeze(
            args.registry, output, Path("frozen/registry.json"), artifacts, "registry"
        )
        for key, package, target in (
            ("app", "magumu", "magumu"),
            ("diagram", "magumu_diagram_worker", "magumu-diagram-worker"),
        ):
            source = compile_target(
                root, output, package, target, "bin", args.build_profile
            )
            freeze(source, output, Path("frozen/bin") / target, artifacts, key)
        build_probes(root, output, scenes, args.build_profile, artifacts)
        freeze_meter(root, output, artifacts)
        require(
            identity == source_identity(root, output),
            "source changed during build; frozen build is incomplete",
        )
        result = {
            "status": "pass",
            "suite_revision": SUITE_REVISION,
            "schema_version": 1,
            "source": identity,
            "python": python,
            "artifacts": artifacts,
            "build_profile": args.build_profile,
            "scenes": scenes,
            "required_scenes": [scene["id"] for scene in scenes],
        }
        for name in ("sources.json", "source.diff"):
            artifacts[name] = {"path": name, "sha256": digest(output / name)}
        atomic_json(output / "manifest.json", result)
        verify_python(python)
        status = {"status": "pass", "manifest": str(output / "manifest.json")}
        progress(f"frozen build ready: {output / 'manifest.json'}")
        return result
    except BaseException as error:
        status["reason"] = str(error) or type(error).__name__
        raise
    finally:
        atomic_json(output / "build-status.json", status)
