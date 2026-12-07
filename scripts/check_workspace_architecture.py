#!/usr/bin/env python3
"""从真实 Cargo 清单验证工作区规模及领域依赖，失败时给出具体边。"""

import json
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
EXPECTED = {
    "core",
    "composition_compat",
    "composition_compat_macros",
    "composition_config",
    "composition_host",
    "composition_native",
    "composition_lua",
    "composition_language_lua",
    "magumu_agent",
    "magumu_run_controller",
    "magumu_session_api",
    "magumu_context",
    "magumu_tasks",
    "magumu_collaboration",
    "magumu_model",
    "magumu_tools_provider",
    "magumu_knowledge",
    "magumu",
    "magumu_tui",
    "magumu_i18n",
    "magumu_mcp",
    "magumu_mcp_protocol",
    "magumu_acp",
    "magumu_acp_protocol",
    "magumu_acp_module",
    "magumu_diagram_protocol",
    "magumu_diagram_worker",
    "magumu_tool_presenter",
    "magumu_syntax_engine",
    "magumu_syntax_module",
    "magumu_tool_presenter_module",
    "magumu_theme_module",
    "magumu_document_reader",
    "magumu_document_formats",
    "magumu_vcs_provider",
    "composition_dual_components",
}
ALLOWED_LOCAL = {
    "magumu_agent": {
        "core",
        "composition_compat",
        "composition_host",
    },
    "magumu_model": {
        "magumu_agent",
        "core",
        "composition_compat",
        "composition_host",
        "composition_config",
    },
    "magumu_tools_provider": {
        "magumu_agent",
        "core",
        "composition_compat",
        "composition_host",
        "composition_config",
    },
    "magumu_run_controller": {
        "magumu_session_api",
        "magumu_context",
        "magumu_tasks",
        "magumu_collaboration",
        "magumu_agent",
        "magumu_model",
        "magumu_tools_provider",
        "magumu_knowledge",
        "core",
        "composition_compat",
        "composition_host",
        "composition_config",
    },
    "magumu_session_api": {
        "magumu_agent",
        "magumu_model",
        "magumu_tools_provider",
        "magumu_knowledge",
        "core",
        "composition_compat",
        "composition_host",
    },
    "magumu_context": {
        "magumu_session_api",
        "magumu_agent",
        "magumu_model",
        "magumu_tools_provider",
        "composition_compat",
    },
    "magumu_tasks": {"magumu_session_api"},
    "magumu_collaboration": {"magumu_session_api"},
    "magumu_knowledge": {
        "composition_compat",
        "composition_host",
        "composition_config",
    },
    "magumu_tool_presenter": {"composition_compat"},
}
KERNEL_EXTERNAL = {
    "serde",
    "serde_json",
    "tokio",
    "tokio-util",
    "futures-util",
    "tracing",
}
RUN_CONTROLLER_IMPLEMENTATIONS = {"reqwest", "image", "base64", "httpdate"}
RUNTIME_INDEPENDENT = {
    "magumu_session_api",
    "magumu_context",
    "magumu_tasks",
    "magumu_collaboration",
    "magumu_tui",
    "magumu_tool_presenter_module",
    "magumu_theme_module",
    "magumu_mcp_protocol",
    "magumu_acp_protocol",
    "magumu_acp_module",
}
MODULE_EXAMPLES = {
    "magumu_mcp": "magumu_mcp_module",
    "magumu_vcs_provider": "magumu_vcs_module",
    "magumu_document_formats": "magumu_document_formats_module",
    "composition_dual_components": "composition_dual_components_module",
}


def ordinary_dependencies(package):
    """普通依赖含可选依赖和平台边，开发测试依赖单独验收。"""
    return {
        dependency["name"]
        for dependency in package["dependencies"]
        if dependency["kind"] is None
    }


def production_graph(packages):
    """保留可选、平台和构建依赖，开发依赖单独处理。"""
    return {
        name: {
            dependency["name"]
            for dependency in package["dependencies"]
            if dependency["kind"] != "dev" and dependency["name"] in packages
        }
        for name, package in packages.items()
    }


def dependency_path(graph, source, target):
    """广度优先返回一条可复现的最短生产路径，环路只访问一次。"""
    paths = [(source,)]
    visited = {source}
    for path in paths:
        for dependency in sorted(graph.get(path[-1], ())):
            if dependency == target:
                return (*path, dependency)
            if dependency not in visited:
                visited.add(dependency)
                paths.append((*path, dependency))
    return ()


def inspect(metadata):
    """只消费 Cargo 的结构化结果，诊断完整列出所有违反边界的项。"""
    members = set(metadata["workspace_members"])
    packages = {
        package["name"]: package
        for package in metadata["packages"]
        if package["id"] in members
    }
    names = set(packages)
    errors = []
    if names != EXPECTED:
        errors.append(
            f"包表失配：缺少={sorted(EXPECTED - names)}，"
            f"额外={sorted(names - EXPECTED)}"
        )
    for name, allowed in ALLOWED_LOCAL.items():
        if name not in packages:
            continue
        dependencies = ordinary_dependencies(packages[name])
        for target in sorted((dependencies & names) - allowed):
            errors.append(f"禁止的领域依赖：{name} -> {target}")
        if name == "magumu_agent":
            for target in sorted(dependencies - names - KERNEL_EXTERNAL):
                errors.append(f"内核混入外围实现依赖：{name} -> {target}")
        if name == "magumu_run_controller":
            for target in sorted(
                dependencies & RUN_CONTROLLER_IMPLEMENTATIONS
            ):
                errors.append(f"运行控制层保留领域实现依赖：{name} -> {target}")
    graph = production_graph(packages)
    for name in sorted(RUNTIME_INDEPENDENT & names):
        path = dependency_path(graph, name, "magumu_run_controller")
        if path:
            errors.append("禁止的运行实现生产路径：" + " -> ".join(path))
    for name, example in MODULE_EXAMPLES.items():
        if name not in packages:
            continue
        targets = packages[name]["targets"]
        # Cargo 为显式 crate-type 使用 rlib 作为 kind。
        libraries = [
            target
            for target in targets
            if set(target["kind"]) & {"lib", "rlib", "cdylib", "dylib"}
        ]
        if len(libraries) != 1 or libraries[0]["crate_types"] != ["rlib"]:
            errors.append(f"{name} 的业务库须为唯一 rlib")
        entries = [
            target
            for target in targets
            if target["name"] == example and "example" in target["kind"]
        ]
        if len(entries) != 1 or entries[0]["crate_types"] != ["cdylib"]:
            errors.append(f"{name} 缺少独立 cdylib example：{example}")
    return errors


def main():
    document = subprocess.check_output(
        [
            "cargo",
            "metadata",
            "--offline",
            "--locked",
            "--no-deps",
            "--format-version",
            "1",
        ],
        cwd=ROOT,
        text=True,
    )
    errors = inspect(json.loads(document))
    if errors:
        raise SystemExit("工作区边界校验失败：\n" + "\n".join(errors))
    print("PASS: 36包、最小内核、领域生产路径与四个动态入口")


if __name__ == "__main__":
    main()
