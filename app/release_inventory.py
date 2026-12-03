"""发布清单的构建、严格解析和逐文件完整性校验。"""

import argparse
import hashlib
import json
import os
import shutil
import stat
import sys
import tempfile
from pathlib import Path, PurePosixPath

MANIFEST = "release-manifest.json"
RUNTIME_LOCK = "runtime.lock"
LIMIT = 16 * 1024 * 1024


class DistributionError(Exception):
    """发布物或受管安装目录违反合同。"""


def unique_object(pairs):
    """在 JSON 边界拒绝重复字段。"""
    result = {}
    for key, value in pairs:
        if key in result:
            raise DistributionError(f"清单字段重复：{key}")
        result[key] = value
    return result


def read_json(path):
    """只从有界常规文件读取 JSON。"""
    flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0)
    flags |= getattr(os, "O_NONBLOCK", 0)
    with os.fdopen(os.open(path, flags), "rb") as stream:
        if not stat.S_ISREG(os.fstat(stream.fileno()).st_mode):
            raise DistributionError(f"清单须为常规文件：{path}")
        raw = stream.read(LIMIT + 1)
    if len(raw) > LIMIT:
        raise DistributionError(f"清单超过大小限制：{path}")
    return json.loads(raw, object_pairs_hook=unique_object)


def relative_path(value):
    """将路径解析为位于发布根内的规范相对路径。"""
    if not isinstance(value, str) or not value or "\\" in value:
        raise DistributionError(f"清单路径无效：{value!r}")
    path = PurePosixPath(value)
    if path.is_absolute() or any(p in (".", "..") for p in value.split("/")):
        raise DistributionError(f"清单路径越界：{value!r}")
    if str(path) != value:
        raise DistributionError(f"清单路径须规范化：{value!r}")
    return path


def regular_file(root, name):
    """逐层拒绝链接与特殊文件，避免目录链接越过发布边界。"""
    path = root
    for part in relative_path(name).parts:
        path = path / part
        if path.is_symlink():
            raise DistributionError(f"发布文件含符号链接：{path}")
    if not stat.S_ISREG(path.stat().st_mode):
        raise DistributionError(f"发布文件须为常规文件：{path}")
    return path


def digest(path):
    """流式计算 SHA-256，避免把大型二进制读入内存。"""
    checksum = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            checksum.update(chunk)
    return checksum.hexdigest()


def inventory(root):
    """枚举发布物所有文件，清单自身除外。"""
    result = {}
    for path in sorted(root.rglob("*")):
        if path.is_symlink():
            raise DistributionError(f"发布物含符号链接：{path}")
        if path.is_dir():
            continue
        name = path.relative_to(root).as_posix()
        if name == MANIFEST:
            continue
        regular_file(root, name)
        result[name] = {
            "sha256": digest(path),
            "size": path.stat().st_size,
            "mode": stat.S_IMODE(path.stat().st_mode),
        }
    return result


def write_manifest(root, modules):
    """在全部发布内容就位后写入完整文件清单。"""
    document = {"format": 1, "files": inventory(root), "modules": modules}
    (root / MANIFEST).write_text(
        json.dumps(document, ensure_ascii=False, indent=2) + "\n",
        encoding="utf-8",
    )


def parse_header(document):
    """发布文档的根结构在边界一次解析。"""
    if (
        not isinstance(document, dict)
        or set(document) != {"format", "files", "modules"}
        or type(document["format"]) is not int
        or document["format"] != 1
    ):
        raise DistributionError("发布清单格式或版本无效")
    return document


def parse_file_records(files):
    """文件路径及完整性元数据均为严格字段集合。"""
    if not isinstance(files, dict) or not files or len(files) > 65_536:
        raise DistributionError("发布清单缺少文件")
    for name, entry in files.items():
        relative_path(name)
        if not isinstance(entry, dict) or set(entry) != {"sha256", "size", "mode"}:
            raise DistributionError(f"文件元数据无效：{name}")
        if type(entry["size"]) is not int or entry["size"] < 0:
            raise DistributionError(f"文件大小无效：{name}")
        if type(entry["mode"]) is not int or entry["mode"] & ~0o777:
            raise DistributionError(f"文件权限无效：{name}")
        checksum = entry["sha256"]
        if (
            not isinstance(checksum, str)
            or len(checksum) != 64
            or any(c not in "0123456789abcdefABCDEF" for c in checksum)
        ):
            raise DistributionError(f"文件摘要格式无效：{name}")
    return files


def verify_directories(root, files):
    """清单外的空目录也属于用户内容，安装器须保留。"""
    expected_directories = set()
    for name in files:
        parent = PurePosixPath(name).parent
        while str(parent) != ".":
            expected_directories.add(parent.as_posix())
            parent = parent.parent
    actual_directories = {
        path.relative_to(root).as_posix() for path in root.rglob("*") if path.is_dir()
    }
    if actual_directories != expected_directories:
        raise DistributionError("发布物包含清单外目录")


def parse_interface(interface):
    """按统一 InterfaceId 规则解析名义接口身份与精确 major。"""
    if not isinstance(interface, dict) or set(interface) != {
        "namespace",
        "name",
        "major",
    }:
        raise DistributionError("模块接口身份无效")
    if type(interface["major"]) is not int or not 0 < interface["major"] <= 0xFFFFFFFF:
        raise DistributionError("模块接口版本无效")
    for key in ("namespace", "name"):
        text = interface[key]
        if (
            not isinstance(text, str)
            or not text
            or not text.isascii()
            or not all(c.isalnum() or c in "._-" for c in text)
        ):
            raise DistributionError("模块接口名称无效")
    return interface


def parse_module(module):
    """一个模块始终位于邻接发布根的 modules 直接子目录。"""
    if not isinstance(module, dict) or set(module) != {
        "name",
        "role",
        "path",
        "interface",
    }:
        raise DistributionError("模块元数据无效")
    if not all(
        isinstance(module[key], str) and module[key] for key in ("name", "role", "path")
    ):
        raise DistributionError("模块元数据须为非空字符串")
    relative_path(module["path"])
    if (
        not module["path"].startswith("modules/")
        or len(PurePosixPath(module["path"]).parts) != 2
    ):
        raise DistributionError("模块须位于发布根的 modules 直接子目录")
    parse_interface(module["interface"])
    return module


def parse_module_records(modules, files):
    """模块身份唯一，代码文件必须与同一发布物的文件表绑定。"""
    if not isinstance(modules, list) or len(modules) > 128:
        raise DistributionError("模块清单须为数组")
    identities = set()
    for value in modules:
        module = parse_module(value)
        if module["name"] in identities or module["path"] not in files:
            raise DistributionError("模块身份重复或模块文件缺失")
        identities.add(module["name"])
    return modules


def verify(root):
    """严格校验完整文件集合；额外文件及目录均视为发布物改变。"""
    document = parse_header(read_json(root / MANIFEST))
    files = parse_file_records(document["files"])
    parse_module_records(document["modules"], files)
    if inventory(root) != files:
        raise DistributionError("发布文件集合、权限或 SHA-256 与清单存在差异")
    verify_directories(root, files)
    return document


def copy_resource(source, destination):
    """只复制常规文件与目录，资源链接明确拒绝。"""
    if source.is_symlink():
        raise DistributionError(f"资源含符号链接：{source}")
    if source.is_dir():
        destination.mkdir(parents=True, exist_ok=True)
        for child in sorted(source.iterdir()):
            copy_resource(child, destination / child.name)
        return
    if not stat.S_ISREG(source.stat().st_mode):
        raise DistributionError(f"资源须为常规文件：{source}")
    if destination.exists():
        raise DistributionError(f"发布路径重复：{destination}")
    destination.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(source, destination)


def library_name(name):
    """按构建宿主平台确定动态模块文件名。"""
    if sys.platform == "win32":
        return name + ".dll"
    if sys.platform == "darwin":
        return "lib" + name + ".dylib"
    return "lib" + name + ".so"


def assemble(root, artifacts, generated, stage, specification=None):
    """从唯一发布规格装配二进制、模块与资源。"""
    if specification is None:
        specification = read_json(root / "app/distribution.json")
    suffix = ".exe" if sys.platform == "win32" else ""
    for name in specification["binaries"]:
        copy_resource(artifacts / (name + suffix), stage / (name + suffix))
    modules = []
    for module in specification["modules"]:
        filename = library_name(module["name"])
        path = "modules/" + filename
        copy_resource(artifacts / filename, stage / path)
        modules.append({**module, "path": path})
    for resource in specification["resources"]:
        source = root / relative_path(resource["source"])
        copy_resource(source, stage / relative_path(resource["destination"]))
    for manifest in specification["module_manifests"]:
        path = stage / relative_path(manifest["path"])
        document = read_json(path)
        target = stage / "modules" / library_name(manifest["module"])
        document["path"] = Path(os.path.relpath(target, path.parent)).as_posix()
        path.write_text(
            json.dumps(document, ensure_ascii=False, indent=2) + "\n",
            encoding="utf-8",
        )
    for pattern in specification["documents"]:
        for source in sorted(root.glob(pattern)):
            relative = source.relative_to(root)
            # doc/ 是仓库内的说明文档根；发布物沿用 docs/ 顶层。
            if relative.parts and relative.parts[0] == "doc":
                relative = Path(*relative.parts[1:])
            copy_resource(source, stage / "docs" / relative)
    for name in specification["generated"]:
        copy_resource(generated / name, stage / name)
    with (stage / RUNTIME_LOCK).open("xb"):
        pass
    write_manifest(stage, modules)
    verify(stage)


def package(root, artifacts, generated, destination):
    """在目标邻接目录构建完整候选，拒绝覆盖已有发布物。"""
    if destination.is_symlink() or (
        destination.exists()
        and (not destination.is_dir() or any(destination.iterdir()))
    ):
        raise DistributionError(f"发布目录已存在：{destination}")
    destination.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(
        prefix=".magumu-package-", dir=destination.parent
    ) as temporary:
        stage = Path(temporary) / "release"
        stage.mkdir()
        assemble(root, artifacts, generated, stage)
        stage.rename(destination)


def main():
    """发布物构建和独立完整性校验命令入口。"""
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    build = commands.add_parser("package")
    for name in ("root", "artifacts", "generated", "destination"):
        build.add_argument("--" + name, required=True, type=Path)
    check = commands.add_parser("verify")
    check.add_argument("release", type=Path)
    arguments = parser.parse_args()
    if arguments.command == "verify":
        verify(arguments.release)
        return
    package(
        arguments.root, arguments.artifacts, arguments.generated, arguments.destination
    )


if __name__ == "__main__":
    try:
        main()
    except (DistributionError, OSError, ValueError) as error:
        sys.exit(f"DistributionError: {error}")
