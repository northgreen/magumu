"""发行构建规格 format 2：严格边界、Cargo 目标绑定及产物路径。"""

import json
import re
import subprocess
from pathlib import Path

from distribution_contract import (
    DistributionError,
    library_name,
    parse_interface,
    read_json,
    relative_path,
)


def fields(value, expected, label):
    """精确字段集合阻止拼写错误和构建元数据泄漏。"""
    if not isinstance(value, dict) or set(value) != set(expected):
        raise DistributionError(f"{label}字段无效")
    return value


def array(value, label):
    if not isinstance(value, list):
        raise DistributionError(f"{label}须为数组")
    return value


def identifier(value):
    if not isinstance(value, str) or not re.fullmatch(r"[A-Za-z0-9_-]+", value):
        raise DistributionError(f"构建目标名称无效：{value!r}")
    return value


def unique(values, label):
    if len(values) != len(set(values)):
        raise DistributionError(f"{label}重复")


def parse_targets(values):
    targets = array(values, "build_targets")
    if not targets:
        raise DistributionError("build_targets缺少目标")
    for target in targets:
        fields(target, ("package", "kind", "name"), "构建目标")
        identifier(target["package"])
        identifier(target["name"])
        if target["kind"] not in ("bin", "lib", "example"):
            raise DistributionError("构建目标kind无效")
    unique(
        [tuple(t[k] for k in ("package", "kind", "name")) for t in targets],
        "构建目标",
    )
    return targets


def target_for(specification, name, kinds):
    """发布身份必须唯一绑定一个指定种类的构建目标。"""
    matches = [
        t
        for t in specification["build_targets"]
        if t["name"] == name and t["kind"] in kinds
    ]
    if len(matches) != 1:
        raise DistributionError(f"发布目标缺失或歧义：{name}")
    return matches[0]


def parse_specification(document):
    """格式、目标、资源和发布身份在进入装配前一次解析。"""
    fields(
        document,
        (
            "format",
            "build_targets",
            "binaries",
            "modules",
            "module_manifests",
            "resources",
            "documents",
            "generated",
        ),
        "发行规格",
    )
    if type(document["format"]) is not int or document["format"] != 2:
        raise DistributionError("发行规格format须为2")
    parse_targets(document["build_targets"])
    parse_identities(document)
    parse_resources(document, relative_path)
    return document


def parse_identities(document):
    """二进制与模块身份分别绑定到唯一兼容的构建目标。"""
    binaries = array(document["binaries"], "binaries")
    for name in binaries:
        identifier(name)
        target_for(document, name, ("bin",))
    unique(binaries, "二进制身份")
    modules = array(document["modules"], "modules")
    for module in modules:
        fields(module, ("name", "role", "interface"), "模块")
        identifier(module["name"])
        identifier(module["role"])
        parse_interface(module["interface"])
        target_for(document, module["name"], ("lib", "example"))
    unique([m["name"] for m in modules], "模块身份")
    used = [target_for(document, n, ("bin",)) for n in binaries]
    used += [
        target_for(document, m["name"], ("lib", "example")) for m in modules
    ]
    if len(used) != len(document["build_targets"]):
        raise DistributionError("构建目标须与发行身份完整绑定")


def parse_resources(document, relative_path):
    modules = {m["name"] for m in document["modules"]}
    manifests = array(document["module_manifests"], "module_manifests")
    for item in manifests:
        fields(item, ("path", "module"), "模块清单")
        relative_path(item["path"])
        identifier(item["module"])
        if item["module"] not in modules:
            raise DistributionError("模块清单引用缺失目标")
    unique([m["path"] for m in manifests], "模块清单路径")
    resources = array(document["resources"], "resources")
    for item in resources:
        fields(item, ("source", "destination"), "资源")
        relative_path(item["source"])
        relative_path(item["destination"])
    unique([r["destination"] for r in resources], "资源目标路径")
    for key in ("documents", "generated"):
        values = array(document[key], key)
        for value in values:
            relative_path(value)
        unique(values, key)


def load_specification(root):
    return parse_specification(read_json(root / "app/distribution.json"))


def cargo_metadata(root):
    return json.loads(
        subprocess.check_output(
            ["cargo", "metadata", "--format-version", "1", "--no-deps"],
            cwd=root,
            text=True,
        )
    )


def target_kind_matches(kind, actual):
    if kind == "lib":
        return bool(
            set(actual) & {"lib", "rlib", "dylib", "cdylib", "staticlib"}
        )
    return kind in actual


def validate_metadata(specification, metadata):
    """通过真实Cargo目标匹配种类和crate-type；同名包也视为歧义。"""
    roots = []
    for item in specification["build_targets"]:
        packages = [
            p for p in metadata["packages"] if p["name"] == item["package"]
        ]
        if len(packages) != 1:
            raise DistributionError(f"Cargo包缺失或歧义：{item['package']}")
        targets = [
            t
            for t in packages[0]["targets"]
            if t["name"] == item["name"]
            and target_kind_matches(item["kind"], t["kind"])
        ]
        if len(targets) != 1:
            raise DistributionError(f"Cargo目标缺失或歧义：{item}")
        target = targets[0]
        required = "bin" if item["kind"] == "bin" else "cdylib"
        if required not in target["crate_types"]:
            raise DistributionError(
                f"Cargo目标crate-type须含{required}：{item}"
            )
        roots.append(Path(target["src_path"]))
    return roots


def build_commands(specification, profile):
    """每个目标独立选择，避免Cargo多包选择器的交叉匹配。"""
    profile_directory(profile)
    commands = []
    for target in specification["build_targets"]:
        command = [
            "cargo",
            "build",
            "--profile",
            profile,
            "-p",
            target["package"],
        ]
        command += (
            ["--lib"]
            if target["kind"] == "lib"
            else ["--" + target["kind"], target["name"]]
        )
        commands.append(command)
    return commands


def profile_directory(profile):
    identifier(profile)
    return {"dev": "debug", "test": "debug", "bench": "release"}.get(
        profile, profile
    )


def artifact_path(specification, artifacts, name, kinds):
    import sys

    target = target_for(specification, name, kinds)
    if target["kind"] == "bin":
        return artifacts / (name + (".exe" if sys.platform == "win32" else ""))
    base = artifacts / "examples" if target["kind"] == "example" else artifacts
    return base / library_name(name)


def build(root, profile, refresh=True, module_names=None):
    """调用方持有共享构建锁，校验后刷新全部工作区入口并逐目标构建。"""
    profile_directory(profile)
    specification = load_specification(root)
    metadata = cargo_metadata(root)
    validate_metadata(specification, metadata)
    if module_names is not None:
        known = {m["name"] for m in specification["modules"]}
        if set(module_names) - known:
            raise DistributionError("构建请求包含未知模块")
        specification = dict(specification)
        specification["build_targets"] = [
            t
            for t in specification["build_targets"]
            if t["kind"] == "bin" or t["name"] in module_names
        ]
    if refresh:
        for package in metadata["packages"]:
            for target in package["targets"]:
                Path(target["src_path"]).touch()
    for command in build_commands(specification, profile):
        subprocess.run(command, cwd=root, check=True)
