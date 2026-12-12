"""Sample floors and hashes for retained scene evidence."""

from pathlib import Path

from performance_baseline.scenarios import business
from performance_baseline.storage import require

from .contracts import digest, inside, read_json

PTY_SIDECARS = (
    "pty/capture/terminal.raw",
    "pty/capture/journal.sqlite",
    "pty/fixture.jsonl",
)


def check_sample_counts(name, result, requested):
    """Accept whole batches and resource observations above the floor."""
    counts = {key: len(values) for key, values in result["raw_samples_ns"].items()}
    counts.update(
        {
            key: len(item["values"])
            for key, item in result.get("raw_samples", {}).items()
        }
    )
    for key, count in counts.items():
        require(
            count >= requested,
            f"{name}: {key} has {count} samples; requested {requested}",
            6,
            "incomplete",
        )


def pty_sidecars(root):
    """Hash the terminal bytes, SQLite journal and local SSE fixture."""
    hashes = {}
    for name in PTY_SIDECARS:
        path = inside(root, name)
        require(path.is_file(), f"missing PTY evidence: {path}", 6, "incomplete")
        hashes[name] = digest(path)
    for suffix in ("-wal", "-shm"):
        name = f"pty/capture/journal.sqlite{suffix}"
        path = inside(root, name)
        if path.is_file():
            hashes[name] = digest(path)
    return hashes


def read_scene_evidence(name, record):
    path = Path(record["path"]).resolve()
    parsed = business(read_json(path, expected_sha256=record["sha256"]))
    if name == "pty":
        require(
            pty_sidecars(path.parent) == record.get("sidecars"),
            "PTY evidence SHA-256 mismatch",
            8,
            "incompatible",
        )
    return parsed
