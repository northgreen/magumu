"""发行构建规格 format 2：严格边界、Cargo 目标绑定及产物路径。"""

import json
import os
import re
import subprocess
from contextlib import nullcontext
from pathlib import Path

from distribution_freshness import BuildFreshness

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
    return parse_specification(
        read_json(root / "packages/app/distribution.json")
    )


def cargo_metadata(root):
    return json.loads(
        subprocess.check_output(
            ["cargo", "metadata", "--format-version", "1"],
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


def exact_selection(targets, metadata):
    """模拟同种类选择器在全部-p包上的实际并集，包括未发行目标。"""
    kind = targets[0]["kind"]
    packages = {t["package"] for t in targets}
    names = {t["name"] for t in targets}
    actual = {
        (package["name"], kind, target["name"])
        for package in metadata["packages"]
        if package["name"] in packages
        for target in package["targets"]
        if target_kind_matches(kind, target["kind"])
        and (kind == "lib" or target["name"] in names)
    }
    return actual == {
        (t["package"], t["kind"], t["name"]) for t in targets
    }


def compatible_batches(targets, metadata):
    """优先完整种类批次，交叉匹配时仅合并精确的子集。"""
    if exact_selection(targets, metadata):
        return [targets]
    batches = []
    for target in targets:
        for batch in batches:
            if exact_selection([*batch, target], metadata):
                batch.append(target)
                break
        else:
            if not exact_selection([target], metadata):
                raise DistributionError(f"Cargo选择器无法精确选择：{target}")
            batches.append([target])
    return batches


def batch_command(targets, profile):
    command = ["cargo", "build", "--profile", profile]
    for package in dict.fromkeys(t["package"] for t in targets):
        command += ["-p", package]
    kind = targets[0]["kind"]
    if kind == "lib":
        return command + ["--lib"]
    for name in dict.fromkeys(t["name"] for t in targets):
        command += ["--" + kind, name]
    return command


def build_commands(specification, profile, metadata):
    """仅合批metadata证明选择集合与发行指定集合一致的目标。"""
    profile_directory(profile)
    validate_metadata(specification, metadata)
    commands = []
    targets = specification["build_targets"]
    for kind in dict.fromkeys(t["kind"] for t in targets):
        candidates = [t for t in targets if t["kind"] == kind]
        for batch in compatible_batches(candidates, metadata):
            commands.append(batch_command(batch, profile))
    return commands


def unified_command(specification, profile, metadata):
    """完整发行目标一次求解features，额外rlib限于已选包。"""
    profile_directory(profile)
    validate_metadata(specification, metadata)
    targets = specification["build_targets"]
    command = ["cargo", "build", "--profile", profile]
    for package in dict.fromkeys(t["package"] for t in targets):
        command += ["-p", package]
    if any(t["kind"] == "lib" for t in targets):
        command.append("--lib")
    for target in targets:
        if target["kind"] != "lib":
            command += ["--" + target["kind"], target["name"]]
    return command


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


def run_build(command, root, locked, collect_artifacts):
    """构建诊断始终可见；成功后返回本轮完整产物链。"""
    if collect_artifacts:
        command = [*command, "--message-format=json"]
    options = {} if locked is None else {
        "env": {**os.environ, "CARGO_TARGET_DIR": str(locked.target)},
    }
    result = subprocess.run(
        command, cwd=root, check=not collect_artifacts,
        **({"stdout": subprocess.PIPE, "text": True}
           if collect_artifacts else {}), **options,
    )
    if not collect_artifacts:
        return []
    artifacts = []
    for line in result.stdout.splitlines():
        message = json.loads(line)
        if message.get("reason") == "compiler-artifact":
            artifacts.append(message)
        elif message.get("reason") == "compiler-message":
            print(message["message"].get("rendered", ""), end="")
    result.check_returncode()
    return artifacts


def build(root, profile, module_names=None, *, locked=None, unified=False,
          collect_artifacts=False):
    """调用方持有共享构建锁；缓存身份变化时纠正入口时间戳。"""
    profile_directory(profile)
    specification = load_specification(root)
    metadata = locked.metadata if locked is not None else cargo_metadata(root)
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
    unified = unified or module_names is None or set(module_names) == {
        m["name"] for m in load_specification(root)["modules"]
    }
    commands = (
        [unified_command(specification, profile, metadata)] if unified
        else build_commands(specification, profile, metadata)
    )
    freshness = BuildFreshness(root, profile_directory(profile), metadata)
    if locked is not None:
        if (
            not locked.lock_held
            or locked.root != freshness.root
            or locked.marker != freshness.marker
        ):
            raise DistributionError("已持构建锁与当前工作区或profile不匹配")
        freshness = locked
    with nullcontext() if locked is not None else freshness.lock():
        for source in freshness.refresh_roots():
            source.touch()
        artifacts = []
        for command in commands:
            artifacts.extend(
                run_build(command, root, locked, collect_artifacts)
            )
        freshness.save()
        return artifacts
