"""共享target的内容身份与产物状态；调用方在整个操作期间持有构建锁。"""

import hashlib
import errno
import json
import os
import re
import tempfile
import time
from contextlib import contextmanager
from pathlib import Path


def tree_files(root, excluded=()):
    """工作树扫描避开版本库、构建输出及Python缓存。"""
    ignored = {".git", ".jj", "target", "__pycache__"}
    excluded = {Path(path).resolve() for path in excluded}
    for directory, children, files in os.walk(root):
        children[:] = sorted(
            child for child in children
            if child not in ignored
            and (Path(directory) / child).resolve() not in excluded
        )
        for name in sorted(files):
            path = Path(directory) / name
            if name not in ignored and path.is_file():
                yield path


def dep_inputs(path):
    """读取公开Makefile dep-info首条规则；保留Windows路径反斜杠。"""
    text = path.read_text(encoding="utf-8").replace("\\\n", "")
    rule = text.split("\n", 1)[0]
    if ": " not in rule:
        return []
    dependencies = rule.split(": ", 1)[1]
    tokens = re.findall(r"(?:\\[ #\\]|[^\s])+", dependencies)
    return [
        Path(re.sub(r"\\([ #\\])", r"\1", token).replace("$$", "$"))
        for token in tokens
    ]


def content_digest(paths):
    digest = hashlib.sha256()
    for path in sorted(set(paths)):
        digest.update(os.fsencode(path))
        digest.update(b"\0")
        if not path.is_file():
            digest.update(b"missing\0")
            continue
        digest.update(b"file\0")
        with path.open("rb") as source:
            for block in iter(lambda: source.read(1024 * 1024), b""):
                digest.update(block)
        digest.update(b"\0")
    return digest.hexdigest()


class BuildFreshness:
    """每次核对公开输入及产物stat，识别独立Cargo调用造成的变化。"""

    def __init__(self, root, profile, metadata):
        self.root = Path(root).resolve()
        self.lock_held = False
        self.target = Path(
            metadata.get("target_directory", self.root / "target")
        )
        if not self.target.is_absolute():
            self.target = self.root / self.target
        self.target = self.target.resolve()
        self.artifacts = self.target / profile
        self.marker = self.target / (".magumu-build-" + profile + ".json")
        self.metadata = metadata
        self.packages = [
            Path(package["manifest_path"]).resolve().parent
            for package in metadata["packages"]
            if package.get("source") is None and "manifest_path" in package
        ]
        cargo_home = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo"))
        self.cached_sources = [
            (cargo_home / "registry").resolve(),
            (cargo_home / "git").resolve(),
        ] + [
            Path(package["manifest_path"]).resolve().parent
            for package in metadata["packages"]
            if package.get("source") is not None and "manifest_path" in package
        ]
        self.local_targets = {
            target["name"].replace("-", "_")
            for package in metadata["packages"]
            if package.get("source") is None
            for target in package.get("targets", [])
        }
        self.artifact_packages = {}
        for package in metadata["packages"]:
            if package.get("source") is not None:
                continue
            owner = str(Path(package["manifest_path"]).resolve().parent)
            names = {package["name"], *(
                target["name"] for target in package.get("targets", [])
            )}
            for name in names:
                normalized = name.replace("-", "_")
                self.artifact_packages.setdefault(normalized, set()).add(owner)
        self.input_prefixes = tuple(
            str(path) + os.sep for path in [self.root, *self.packages]
        )
        self.cache_prefixes = tuple(
            str(path) + os.sep for path in self.cached_sources
        )
        self.target_prefix = str(self.target) + os.sep
        self.package_directories = {str(path) for path in self.packages}

    def hash_input(self, path):
        """输入已解析为绝对路径；Cargo缓存和target由身份及stat覆盖。"""
        resolved = str(path)
        if resolved.startswith(self.target_prefix):
            return False
        # 前缀集合一次预计算，避免每个输入创建数百组Path父目录。
        if resolved.startswith(self.input_prefixes):
            return True
        return not resolved.startswith(self.cache_prefixes)

    @contextmanager
    def lock(self):
        """共享target/profile串行执行脚本构建，锁文件保留以稳定身份。"""
        if self.lock_held:
            raise RuntimeError("构建锁已持有，请复用已持锁构建路径")
        self.target.mkdir(parents=True, exist_ok=True)
        path = self.marker.with_suffix(".lock")
        flags = os.O_RDWR | os.O_CREAT | getattr(os, "O_NOFOLLOW", 0)
        descriptor = os.open(path, flags, 0o600)
        try:
            if os.name == "nt":
                import msvcrt

                if os.fstat(descriptor).st_size == 0:
                    os.write(descriptor, b"\0")
                os.lseek(descriptor, 0, os.SEEK_SET)
                waiting = False
                while True:
                    try:
                        msvcrt.locking(descriptor, msvcrt.LK_NBLCK, 1)
                        break
                    except OSError as error:
                        if error.errno not in (errno.EACCES, errno.EAGAIN):
                            raise
                        if not waiting:
                            print("等待共享构建锁……", flush=True)
                            waiting = True
                        time.sleep(0.05)
            else:
                import fcntl

                try:
                    fcntl.flock(descriptor, fcntl.LOCK_EX | fcntl.LOCK_NB)
                except BlockingIOError:
                    print("等待共享构建锁……", flush=True)
                    fcntl.flock(descriptor, fcntl.LOCK_EX)
            self.lock_held = True
            yield
        finally:
            self.lock_held = False
            os.close(descriptor)

    def snapshot(self):
        # 增量中间对象由Cargo管理；对外产物与指纹stat识别外部构建。
        excluded = [self.artifacts / name for name in (
            "timings", "incremental",
        )]
        artifacts = list(tree_files(self.artifacts, excluded))
        signature = {str(path): [] for path in self.packages}
        inputs = list(tree_files(self.root, [self.target]))
        for package in self.packages:
            if not package.is_relative_to(self.root):
                inputs.extend(tree_files(package, [self.target]))
        for path in artifacts:
            owners = self.artifact_owners(path)
            if owners:
                stat = path.stat()
                entry = [
                    str(path.relative_to(self.artifacts)), stat.st_size,
                    stat.st_mtime_ns, stat.st_ctime_ns, stat.st_ino,
                ]
                for owner in owners:
                    signature[owner].append(entry)
            stem = re.sub(r"-[0-9a-f]{16}$", "", path.stem)
            stem = stem.replace("-", "_")
            if path.suffix == ".d" and stem in self.local_targets:
                inputs.extend(
                    p if p.is_absolute() else self.root / p
                    for p in dep_inputs(path)
                )
        global_digest, package_digests = self.input_digests(inputs)
        return {
            "format": 3, "root": str(self.root),
            "global": global_digest, "packages": package_digests,
            "artifacts": signature,
        }

    def artifact_owners(self, path):
        """按Cargo目标和包名归属产物，外部依赖变体由Cargo自行核验。"""
        relative = path.relative_to(self.artifacts)
        if relative.parts[0] in {".fingerprint", "build"}:
            if len(relative.parts) < 3:
                return set()
            name = relative.parts[1]
        else:
            name = path.stem
        name = re.sub(r"-[0-9a-f]{16}$", "", name).replace("-", "_")
        owners = set(self.artifact_packages.get(name, ()))
        # Rust库的lib前缀与同名可执行目标都可能出现，保留所有候选所有者。
        if name.startswith("lib"):
            owners.update(self.artifact_packages.get(name[3:], ()))
        return owners

    def input_digests(self, inputs):
        global_inputs = []
        package_inputs = {str(path): [] for path in self.packages}
        for path in {path.resolve() for path in set(inputs)}:
            if not self.hash_input(path):
                continue
            owner = self.input_owner(path)
            if owner is None:
                global_inputs.append(path)
            else:
                package_inputs[owner].append(path)
        return content_digest(global_inputs), {
            package: content_digest(paths)
            for package, paths in sorted(package_inputs.items())
        }

    def input_owner(self, path):
        """按最近manifest目录归属；共享Cargo配置和未知输入整组刷新。"""
        if path.name in {
            "Cargo.toml", "Cargo.lock", "rust-toolchain", "rust-toolchain.toml",
        } or ".cargo" in path.parts:
            return None
        directory = str(path.parent)
        while directory not in self.package_directories:
            parent = os.path.dirname(directory)
            if parent == directory:
                return None
            directory = parent
        return directory

    def refresh_roots(self):
        """共享身份一致时，只刷新源码或本包产物发生变化的入口。"""
        current = self.snapshot()
        previous = self.previous_snapshot()
        stable = (
            isinstance(previous, dict)
            and all(previous.get(key) == current[key] for key in (
                "format", "root", "global",
            ))
            and isinstance(previous.get("packages"), dict)
            and previous["packages"].keys() == current["packages"].keys()
            and isinstance(previous.get("artifacts"), dict)
            and previous["artifacts"].keys() == current["artifacts"].keys()
        )
        changed = None
        if isinstance(previous, dict) and stable:
            changed = {
                package for package, digest in current["packages"].items()
                if previous["packages"][package] != digest
                or (
                    previous["artifacts"][package]
                    != current["artifacts"][package]
                )
            }
        return sorted({
            Path(target["src_path"])
            for package in self.metadata["packages"]
            if package.get("source") is None
            and (changed is None or (
                "manifest_path" in package
                and str(Path(package["manifest_path"]).resolve().parent)
                in changed
            ))
            for target in package.get("targets", [])
            if "src_path" in target
        })

    def previous_snapshot(self):
        try:
            return json.loads(self.marker.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return None

    def matches(self):
        return self.previous_snapshot() == self.snapshot()

    def save(self):
        snapshot = self.snapshot()
        self.target.mkdir(parents=True, exist_ok=True)
        descriptor, temporary = tempfile.mkstemp(
            prefix=self.marker.name + ".", dir=self.target
        )
        try:
            with os.fdopen(descriptor, "w", encoding="utf-8") as stream:
                json.dump(snapshot, stream, sort_keys=True)
            os.replace(temporary, self.marker)
        finally:
            Path(temporary).unlink(missing_ok=True)
