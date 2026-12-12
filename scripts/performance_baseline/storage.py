"""Strict JSON, atomic persistence and explicit CLI failures."""

import hashlib
import json
import math
import os
import tempfile
from pathlib import Path


class Failure(Exception):
    """An expected failure with a stable process exit code."""

    def __init__(self, message, code=7, status="error"):
        super().__init__(message)
        self.code = code
        self.status = status


class MissingField(Failure):
    """A required contract field is absent from an otherwise parsed object."""


def require(condition, message, code=7, status="error"):
    if not condition:
        raise Failure(message, code, status)


def unique_object(pairs):
    result = {}
    for key, value in pairs:
        require(key not in result, f"duplicate JSON key: {key}")
        result[key] = value
    return result


def reject_constant(value):
    raise Failure(f"non-finite JSON number: {value}")


def check_finite(value):
    if isinstance(value, float):
        require(math.isfinite(value), "non-finite JSON number")
    elif isinstance(value, dict):
        for item in value.values():
            check_finite(item)
    elif isinstance(value, list):
        for item in value:
            check_finite(item)
    return value


def loads(text):
    try:
        value = json.loads(
            text,
            object_pairs_hook=unique_object,
            parse_constant=reject_constant,
        )
    except (ValueError, RecursionError) as error:
        raise Failure(f"invalid JSON: {error}") from error
    return check_finite(value)


def read_json(path):
    return loads(Path(path).read_text(encoding="utf-8"))


def atomic_json(path, value):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    name = None
    try:
        with tempfile.NamedTemporaryFile(
            mode="w",
            encoding="utf-8",
            dir=path.parent,
            prefix=f".{path.name}.",
            delete=False,
        ) as stream:
            name = stream.name
            json.dump(value, stream, allow_nan=False, sort_keys=True, indent=2)
            stream.write("\n")
            stream.flush()
            os.fsync(stream.fileno())
        os.replace(name, path)
    finally:
        if name and os.path.exists(name):
            os.unlink(name)


def sha256(path):
    digest = hashlib.sha256()
    with open(path, "rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def fields(value, names, label):
    require(isinstance(value, dict), f"{label}: expected object")
    for name in names.split():
        if name not in value:
            raise MissingField(f"{label}: missing {name}")
    return value


def number(value, label, positive=False):
    require(type(value) in (int, float), f"{label}: expected number")
    require(math.isfinite(value), f"{label}: expected finite number")
    require(value > 0 if positive else value >= 0, f"{label}: invalid sign")
    return value


def integer(value, label, minimum=1):
    require(
        type(value) is int and value >= minimum,
        f"{label}: expected integer >= {minimum}",
    )
    return value


def text(value, label):
    require(
        isinstance(value, str) and bool(value.strip()),
        f"{label}: expected nonempty string",
    )
    return value


def digest(value, label):
    text(value, label)
    require(
        len(value) == 64 and all(c in "0123456789abcdef" for c in value),
        f"{label}: expected lowercase SHA-256",
    )
    return value
