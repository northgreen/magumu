"""Evidence storage, validated scene registry and frozen artifact checks."""

import hashlib
import json
import re
import subprocess
import sys
from pathlib import Path

from performance_baseline.storage import Failure, require

from .timeouts import SCENE_LIMIT

SUITE_REVISION = "magumu-performance-suite-2026-12-12-v1"
REGISTRY = Path(__file__).with_name("scenes.json")


def python_identity(executable=None):
    """Bind the resolved interpreter binary and its actual runtime version."""
    path = Path(executable or sys.executable).resolve(strict=True)
    version = subprocess.check_output(
        [str(path), "-I", "-c", "import sys; print(sys.version)"], text=True, timeout=10
    ).strip()
    return {"path": str(path), "sha256": digest(path), "version": version}


def verify_python(expected):
    require(
        Path(sys.executable).resolve() == Path(expected["path"]),
        "running Python interpreter path differs from manifest",
        8,
        "incompatible",
    )
    actual = {
        "path": str(Path(sys.executable).resolve()),
        "sha256": digest(expected["path"]),
        "version": sys.version,
    }
    require(
        actual == expected, "Python interpreter identity mismatch", 8, "incompatible"
    )
    return expected["path"]


def digest(path):
    """Hash files without loading frozen binaries into memory."""
    value = hashlib.sha256()
    with Path(path).open("rb") as source:
        for block in iter(lambda: source.read(1024 * 1024), b""):
            value.update(block)
    return value.hexdigest()


def read_json(path, *, expected_sha256=None):
    """Parse the exact bytes checked by the optional SHA-256 pin."""

    def pairs(items):
        result = {}
        for key, value in items:
            require(key not in result, f"duplicate JSON key: {key}")
            result[key] = value
        return result

    def invalid(value):
        raise Failure(f"non-finite JSON number: {value}")

    path = Path(path)
    raw = path.read_bytes()
    if expected_sha256 is not None:
        require(
            hashlib.sha256(raw).hexdigest() == expected_sha256,
            f"SHA-256 mismatch: {path}",
            8,
            "incompatible",
        )
    return json.loads(raw, object_pairs_hook=pairs, parse_constant=invalid)


def identifier(value):
    require(
        isinstance(value, str) and re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9_.-]*", value),
        f"invalid scene or artifact identifier: {value!r}",
    )
    return value


def registry(path):
    """Parse the required scene set and explicit producer argv arrays."""
    document = read_json(path)
    require(document.get("schema_version") == 1, "unsupported registry")
    scenes = document.get("scenes")
    require(isinstance(scenes, list) and scenes, "registry has no scenes")
    names = [identifier(scene["id"]) for scene in scenes]
    require(len(set(names)) == len(names), "duplicate scene identifiers")
    for scene in scenes:
        argv = scene.get("argv")
        require(
            isinstance(argv, list)
            and argv
            and all(
                isinstance(item, str) and item and "\0" not in item for item in argv
            ),
            f"invalid producer argv: {scene['id']}",
        )
        require("--scenario-result" not in argv, "scene must execute a producer")
        require("--output" not in argv, "baseline collector owns producer output")
        identifier(scene["binary"])
        limit = scene.get("max_samples", 1000)
        require(
            type(limit) is int and 100 <= limit <= 1000,
            f"invalid sample ceiling: {scene['id']}",
        )
        timeout = scene.get("timeout_seconds", 1)
        require(
            type(timeout) is int and 1 <= timeout <= SCENE_LIMIT,
            f"invalid scene timeout: {scene['id']}",
        )
        environment = scene.get("env", {})
        require(
            isinstance(environment, dict)
            and all(
                isinstance(key, str)
                and key
                and "=" not in key
                and "\0" not in key
                and isinstance(value, str)
                and "\0" not in value
                for key, value in environment.items()
            ),
            f"invalid scene environment: {scene['id']}",
        )
        if "package" in scene:
            for key in ("package", "target"):
                identifier(scene[key])
            require(
                isinstance(scene.get("filter"), str) and scene["filter"],
                f"missing exact test filter: {scene['id']}",
            )
            require(
                scene.get("kind", "test") in ("test", "lib"),
                "probe kind must be test or lib",
            )
            features = scene.get("features", [])
            require(isinstance(features, list), "features must be an array")
            for feature in features:
                identifier(feature)
    return document


def inside(root, relative):
    """Require manifest members to stay inside their frozen package."""
    require(isinstance(relative, str), "artifact path must be a string")
    path = (root / relative).resolve()
    require(
        path.is_relative_to(root.resolve()), f"artifact escapes package: {relative}"
    )
    return path


def check_samples(scenes, samples):
    for scene in scenes:
        limit = scene.get("max_samples", 1000)
        require(
            type(samples) is int and 100 <= samples <= limit,
            f"{scene['id']}: --samples must be in 100..{limit}",
            2,
        )


def check_manifest_hash(path, expected_sha256):
    require(
        digest(path) == expected_sha256,
        f"manifest SHA-256 mismatch: {path}",
        8,
        "incompatible",
    )


def load_manifest(path, expected_sha256=None):
    """Verify every frozen file before invoking any measurement."""
    path = Path(path).resolve()
    expected_sha256 = digest(path) if expected_sha256 is None else expected_sha256
    document = read_json(path, expected_sha256=expected_sha256)
    require(
        isinstance(document.get("python"), dict),
        "manifest lacks Python interpreter identity",
        8,
        "incompatible",
    )
    verify_python(document["python"])
    require(document.get("suite_revision") == SUITE_REVISION, "suite revision mismatch")
    artifacts = document["artifacts"]
    require(isinstance(artifacts, dict) and artifacts, "missing artifacts")
    for name, record in artifacts.items():
        identifier(name)
        frozen = inside(path.parent, record["path"])
        require(
            frozen.is_file() and digest(frozen) == record["sha256"],
            f"frozen artifact SHA-256 mismatch: {name}",
            8,
            "incompatible",
        )
    registry_path = inside(path.parent, artifacts["registry"]["path"])
    frozen_registry = registry(registry_path)
    require(
        document["scenes"] == frozen_registry["scenes"],
        "manifest scene coverage differs from frozen registry",
    )
    expected = {scene["id"] for scene in document["scenes"]}
    require(
        set(document["required_scenes"]) == expected,
        "manifest required scene coverage is incomplete",
    )
    for scene in document["scenes"]:
        require(scene["binary"] in artifacts, f"scene binary missing: {scene['id']}")
        if "package" in scene:
            require(
                f"probe-{scene['id']}" in artifacts,
                f"frozen probe missing: {scene['id']}",
            )
    check_manifest_hash(path, expected_sha256)
    return document


def new_directory(path):
    """Reserve evidence once; existing evidence is always preserved."""
    path = Path(path).resolve()
    path.mkdir(parents=True, exist_ok=False)
    return path


def coverage(expected, completed):
    """Full coverage is the sole successful aggregate outcome."""
    missing = sorted(set(expected) - set(completed))
    extra = sorted(set(completed) - set(expected))
    return {
        "status": "incomplete" if missing or extra else "pass",
        "required": sorted(expected),
        "completed": sorted(completed),
        "missing": missing,
        "unexpected": extra,
    }
