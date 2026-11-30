"""检查真实 Cargo 普通依赖图，防止以运行时开关掩盖静态实现。"""

import argparse
import json
import os
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
LOCK = Path("/home/ictye/Projects/.magumu-workspaces/build.lock")
FAMILIES = {
    "diagram": {"figurehead", "magumu_diagram_worker"},
    "themes": {"magumu_theme_module"},
    "vcs": {"magumu_vcs_provider", "magumu_vcs_module"},
    "mcp": {"magumu_mcp", "rmcp"},
    # magumu_acp 仅保留宿主传输及子进程责任；SDK 实现须只存在于模块。
    "acp": {"magumu_acp_module", "agent-client-protocol"},
    "syntax": {
        "tree-sitter",
        "tree-sitter-highlight",
        "tree-sitter-rust",
        "tree-sitter-lua",
        "tree-sitter-python",
        "tree-sitter-javascript",
        "tree-sitter-typescript",
        "tree-sitter-json",
        "tree-sitter-bash",
    },
}


def normal_dependencies():
    """同一构建锁内读取普通边，开发测试依赖与构建时依赖单独排除。"""
    common = subprocess.run(
        [
            "git",
            "-C",
            str(ROOT),
            "rev-parse",
            "--path-format=absolute",
            "--git-common-dir",
        ],
        check=True,
        text=True,
        capture_output=True,
    ).stdout.strip()
    target = Path(common).parent / "target"
    result = subprocess.run(
        [
            "flock",
            str(LOCK),
            "cargo",
            "tree",
            "--offline",
            "--locked",
            "-p",
            "magumu",
            "--edges",
            "normal",
            "--prefix",
            "none",
            "--color",
            "never",
        ],
        cwd=ROOT,
        text=True,
        capture_output=True,
        check=True,
        env={**os.environ, "CARGO_TARGET_DIR": str(target), "CARGO_BUILD_JOBS": "1"},
        timeout=1800,
    )
    packages = {line.split()[0] for line in result.stdout.splitlines() if line.strip()}
    return packages, result.stdout


def main():
    """默认检查完整目标；阶段检查必须显式列出已实现的边界。"""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--scope", action="append", choices=tuple(FAMILIES))
    parser.add_argument("--out", type=Path)
    arguments = parser.parse_args()
    scopes = arguments.scope or list(FAMILIES)
    packages, tree = normal_dependencies()
    violations = {
        scope: sorted(packages & FAMILIES[scope])
        for scope in scopes
        if packages & FAMILIES[scope]
    }
    report = {
        "scopes": scopes,
        "violations": violations,
        "normal_dependency_tree": tree,
    }
    text = json.dumps(report, ensure_ascii=False, indent=2) + "\n"
    if arguments.out:
        arguments.out.parent.mkdir(parents=True, exist_ok=True)
        arguments.out.write_text(text)
    if violations:
        raise AssertionError("宿主仍链接可选实现：" + json.dumps(violations))
    print("PASS: 普通宿主静态依赖已移除 " + ", ".join(scopes))


if __name__ == "__main__":
    main()
