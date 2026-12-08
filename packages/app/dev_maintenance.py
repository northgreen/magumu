"""完整dev发行构建与debug产物维护；增量缓存保留。"""

import argparse
import csv
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from distribution_freshness import BuildFreshness
from release_inventory import (
    DistributionError, artifact_path, build_distribution, cargo_metadata,
    load_specification,
)


def arguments(argv=None):
    """两个Make入口共享相同维护流程。"""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=("dev", "sweep"))
    parser.add_argument("--dry-run", "--preview", action="store_true")
    return parser.parse_args(argv)


def check_tools():
    """在任何构建或时间戳修改前检查已安装工具。"""
    for name in ("cargo", "cargo-sweep"):
        if shutil.which(name) is None:
            raise DistributionError(f"缺少工具：{name}")
    tool = shutil.which("cargo-sweep")
    version = subprocess.check_output([tool, "sweep", "--version"], text=True)
    if re.search(r"\b0\.8\.\d+\b", version) is None:
        raise DistributionError("维护脚本要求cargo-sweep 0.8.x")
    return tool


def check_cargo_processes():
    """进程列表仅辅助协调；共享脚本锁负责整个维护批次。"""
    if os.name == "nt":
        output = subprocess.check_output(
            ["tasklist", "/FO", "CSV", "/NH"], text=True
        )
        names = [row[0] for row in csv.reader(output.splitlines()) if row]
    else:
        names = subprocess.check_output(
            ["ps", "-A", "-o", "comm="], text=True
        ).splitlines()
    if any(Path(name.strip()).stem in {"cargo", "rustc"} for name in names):
        raise DistributionError("发现Cargo/rustc进程，请等待其退出后重试")


def check_debug_paths(debug):
    """扫描前拒绝目录链接，确保工具的实际扫描根保持在debug内。"""
    if debug.is_symlink():
        raise DistributionError(f"debug目录含符号链接：{debug}")
    debug.mkdir(parents=True, exist_ok=True)
    for directory, children, _ in os.walk(debug):
        for child in children:
            path = Path(directory) / child
            if path.is_symlink():
                raise DistributionError(f"debug子目录含符号链接：{path}")


def sweep_command(tool, view, debug, option):
    """metadata仅暴露debug；release始终位于扫描根之外。"""
    command = [tool, "sweep", *option, str(view)]
    result = subprocess.run(
        command, cwd=view, check=True, text=True,
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
        env={**os.environ, "CARGO_TARGET_DIR": str(debug)},
    )
    print(result.stdout, end="", flush=True)
    # 0.8可能记录错误后返回成功，必须提升为可见失败。
    if any(tag in result.stdout for tag in ("[ERROR]", "[WARN]")):
        raise DistributionError("cargo-sweep报告失败，请检查上方输出")


def check_artifacts(root, debug):
    """复验完整开发宿主及全部官方模块存在。"""
    specification = load_specification(root)
    names = [(name, ("bin",)) for name in specification["binaries"]]
    names += [(m["name"], ("lib", "example"))
              for m in specification["modules"]]
    for name, kinds in names:
        path = artifact_path(specification, debug, name, kinds)
        if not path.is_file():
            raise DistributionError(f"保留构件缺失：{path}")


def protect_artifacts(debug, artifacts, metadata):
    """JSON包含fresh依赖；哈希明确时精确保留，否则保留该包全部组。"""
    groups = list((debug / ".fingerprint").glob("*"))
    packages = {p["id"]: p["name"] for p in metadata["packages"]
                if "id" in p}
    for artifact in artifacts:
        hashes = set()
        for filename in artifact["filenames"]:
            hashes.update(re.findall(r"-([0-9a-f]{16})(?:[./\\]|$)", filename))
        package = packages.get(artifact["package_id"])
        matched = [p for p in groups if p.name.rsplit("-", 1)[-1] in hashes]
        if not matched:
            if package is None:
                raise DistributionError("当前产物缺少可识别的Cargo包身份")
            matched = [p for p in groups if p.name.startswith(package + "-")]
        if not matched:
            raise DistributionError(f"当前产物缺少指纹组：{package}")
        for group in matched:
            for path in group.iterdir():
                if path.is_symlink():
                    raise DistributionError(f"当前指纹含符号链接：{path}")
                if path.is_file():
                    os.utime(path, ns=(time.time_ns(), path.stat().st_mtime_ns))


def maintain(root, dry_run=False):
    """任一前置步骤失败即停止；构建锁覆盖时间戳至最终复验。"""
    tool = check_tools()
    configured = os.environ.get("CARGO_TARGET_DIR")
    if configured is None:
        common = subprocess.check_output([
            "git", "-C", str(root), "rev-parse",
            "--path-format=absolute", "--git-common-dir",
        ], text=True).strip()
        os.environ["CARGO_TARGET_DIR"] = str(Path(common).parent / "target")
    try:
        maintain_target(root, tool, dry_run)
    finally:
        if configured is None:
            os.environ.pop("CARGO_TARGET_DIR", None)


def maintain_target(root, tool, dry_run):
    """显式target可覆盖默认共享目录；子构建继承相同绝对路径。"""
    metadata = cargo_metadata(root)
    freshness = BuildFreshness(root, "debug", metadata)
    with freshness.lock():
        check_cargo_processes()
        with tempfile.TemporaryDirectory(prefix="magumu-sweep-") as temporary:
            view = Path(temporary)
            (view / "Cargo.toml").write_text(
                '[package]\nname="magumu-sweep-view"\nversion="0.0.0"\n'
                '[workspace]\n', encoding="utf-8",
            )
            (view / "src").mkdir()
            (view / "src/lib.rs").write_text("", encoding="utf-8")
            maintenance_batch(root, freshness, tool, view, dry_run)


def maintenance_batch(root, freshness, tool, view, dry_run):
    """sweep只处理工具认识的指纹组，examples和incremental保留。"""
    debug = freshness.artifacts
    print(f"开发维护：{debug}；保留release、examples和incremental", flush=True)
    check_debug_paths(debug)
    sweep_command(tool, view, debug, ["--stamp"])
    print("正在构建完整开发发行组合……", flush=True)
    artifacts = build_distribution(
        root, "dev", locked=freshness, unified=True, collect_artifacts=True,
    )
    protect_artifacts(debug, artifacts, freshness.metadata)
    freshness.save()
    check_artifacts(root, debug)
    print("正在预览旧debug产物……", flush=True)
    sweep_command(tool, view, debug, ["--file", "--dry-run"])
    if dry_run:
        print("预览完成，旧产物保持原样", flush=True)
        return
    sweep_command(tool, view, debug, ["--file"])
    # 自己的回收和atime保护已完成，后续源码身份仍由Cargo逐项核验。
    freshness.save()
    print("正在复验完整开发发行组合……", flush=True)
    build_distribution(root, "dev", locked=freshness, unified=True)
    check_artifacts(root, debug)


if __name__ == "__main__":
    try:
        options = arguments()
        maintain(Path(__file__).resolve().parents[2], options.dry_run)
    except (DistributionError, OSError, ValueError,
            subprocess.CalledProcessError) as error:
        sys.exit(f"DevMaintenanceError: {error}")
