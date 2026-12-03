"""2026 年 MCP 固定宿主、官方安装目录及晚编译 DLL 验收。

显式指定共享 target、唯一锁和仓库外 evidence；锁内只编译并复制固定产物，
运行时释放构建锁。所有对端只在本机，临时安装与二进制在结束后自动删除。
"""

import argparse
import contextlib
import fcntl
import hashlib
import json
import os
import shutil
import socket
import subprocess
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def run(command, env, cwd, log):
    if (command[0] == "cargo" and command[1] in ("test", "build")
            and shutil.disk_usage(ROOT).free < 10 * 1024**3):
        raise RuntimeError("磁盘空闲低于10GiB，停止构建")
    result = subprocess.run(
        command,
        check=False,
        env=env,
        cwd=cwd,
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        timeout=900 if command[0] == "cargo" else 180,
    )
    visible = result.stdout
    if "--message-format=json" in command:
        visible = "\n".join(line for line in result.stdout.splitlines()
                            if not line.startswith("{"))
        for line in result.stdout.splitlines():
            if line.startswith("{"):
                row = json.loads(line)
                if row.get("reason") == "compiler-message":
                    visible += row["message"].get("rendered", "")
    with log.open("a") as stream:
        stream.write("$ " + " ".join(map(str, command)) + "\n" + visible + "\n")
    print(visible[-3000:], flush=True)
    if result.returncode:
        raise RuntimeError(f"命令失败({result.returncode}): {command}")
    return result.stdout


@contextlib.contextmanager
def build_lock(path):
    with path.open("a") as stream:
        deadline = time.monotonic() + 600
        while True:
            try:
                fcntl.flock(stream, fcntl.LOCK_EX | fcntl.LOCK_NB)
                break
            except BlockingIOError:
                if time.monotonic() >= deadline:
                    raise RuntimeError(
                        "共享构建锁等待超过600秒；结束本次验收并稍后重跑"
                    )
                time.sleep(0.2)
        try:
            if shutil.disk_usage(ROOT).free < 10 * 1024**3:
                raise RuntimeError("磁盘空闲低于10GiB，停止构建")
            yield
        finally:
            fcntl.flock(stream, fcntl.LOCK_UN)


def host(package, target, destination, env, log):
    output = run(["cargo", "test", "-p", package, *target, "--no-run",
                  "--message-format=json"], env, ROOT, log)
    artifacts = [json.loads(line) for line in output.splitlines() if line.startswith("{")]
    binaries = [row["executable"] for row in artifacts
                if row.get("reason") == "compiler-artifact" and row.get("executable")]
    shutil.copy2(binaries[-1], destination)
    symbols = subprocess.check_output(["nm", "-C", str(destination)], text=True)
    if "rmcp::" in symbols or "magumu_mcp::" in symbols:
        raise RuntimeError("固定宿主链接了真实MCP实现")


def manifest(installation, module):
    paths = [installation / "mcp-host", installation / "magumu", module]
    files = {
        str(path.relative_to(installation)): {
            "size": path.stat().st_size,
            "mode": path.stat().st_mode & 0o777,
            "sha256": digest(path),
        }
        for path in paths
    }
    document = {
        "format": 1,
        "files": files,
        "modules": [
            {
                "name": "magumu_mcp_module",
                "role": "mcp",
                "path": str(module.relative_to(installation)),
                "interface": {
                    "namespace": "composition",
                    "name": "component_module",
                    "major": 1,
                },
            }
        ],
    }
    (installation / "release-manifest.json").write_text(json.dumps(document))
    return document


def gates(env, log):
    commands = [
        ["cargo", "test", "-p", "magumu_mcp", "-p", "magumu_mcp_protocol", "--tests"],
        ["cargo", "test", "-p", "magumu", "--test", "mcp_config",
         "--test", "mcp_dynamic", "--test", "mcp_oauth"],
        ["cargo", "test", "-p", "magumu", "--lib", "mcp::lifetime::tests"],
        ["cargo", "test", "-p", "composition_native", "--lib",
         "resume_wakes_localset_worker_awaiting_host_reply"],
        ["cargo", "clippy", "-p", "magumu_mcp", "-p", "magumu_mcp_protocol",
          "--all-targets", "--", "-D", "warnings"],
        ["cargo", "clippy", "-p", "magumu", "--lib", "--tests", "--", "-D", "warnings"],
        ["cargo", "clippy", "-p", "magumu_orchestration",
         "-p", "composition_native", "--lib", "--", "-D", "warnings"],
        ["cargo", "fmt", "--all", "--check"],
    ]
    for command in commands:
        run(command, env, ROOT, log)
    docs = ["cargo", "doc", "-p", "magumu_mcp", "-p", "magumu_mcp_protocol",
             "--no-deps"]
    run(docs, dict(env, RUSTDOCFLAGS="-D missing_docs -D rustdoc::broken_intra_doc_links"),
        ROOT, log)
    return commands + [docs]


def offline(binary, env, project, log):
    marker = project / "must-not-run"
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        listener.listen()
        listener.settimeout(0.05)
        source = {
            "roles": [{"name": "reader", "system_prompt": "fixture", "tools": []}],
            "providers": [],
            "mcp": {
                "servers": {
                    "stdio": {
                        "enabled": True,
                        "connection": {
                            "transport": "stdio",
                            "settings": {
                                "command": "python3",
                                "directory": str(project),
                                "args": [
                                    "-c",
                                    f"open({str(marker)!r},'w').write('ran')",
                                ],
                            },
                        },
                    },
                    "http": {
                        "enabled": True,
                        "connection": {
                            "transport": "streamable_http",
                            "settings": {
                                "endpoint": f"http://127.0.0.1:{listener.getsockname()[1]}/mcp",
                                "allow_private": True,
                            },
                        },
                    },
                }
            },
        }
        path = project / "config.json"
        path.write_text(json.dumps(source))
        run([str(binary), "config", "check", "--config", str(path)], env, project, log)
        schema = run(
            [str(binary), "config", "schema", "--config", str(path)], env, project, log
        )
        json.loads(schema)
        assert not marker.exists()
        try:
            listener.accept()
        except TimeoutError:
            pass
        else:
            raise RuntimeError("离线配置查询意外联网")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--target", type=Path, required=True)
    parser.add_argument("--lock", type=Path, required=True)
    parser.add_argument("--evidence", type=Path, required=True)
    options = parser.parse_args()
    evidence = options.evidence.resolve()
    evidence.mkdir(parents=True, exist_ok=True)
    log = evidence / "acceptance.log"
    with log.open("a") as stream:
        stream.write("\n=== MCP external acceptance attempt ===\n")
    env = dict(
        os.environ, CARGO_TARGET_DIR=str(options.target.resolve()), CARGO_BUILD_JOBS="1"
    )
    with tempfile.TemporaryDirectory(
        prefix="mcp-acceptance-", dir=evidence
    ) as temporary:
        work = Path(temporary)
        install = work / "install"
        (install / "modules").mkdir(parents=True)
        with build_lock(options.lock):
            verified_gates = gates(env, log)
            host("magumu_mcp_protocol", ["--test", "external"],
                 install / "protocol-host", env, log)
            host("magumu", ["--lib"], install / "mcp-host", env, log)
            run(["cargo", "build", "-p", "magumu", "--bin", "magumu"], env, ROOT, log)
            shutil.copy2(options.target / "debug/magumu", install / "magumu")
            run(["cargo", "build", "-p", "magumu_mcp", "--example",
                 "magumu_mcp_module"], env, ROOT, log)
            module = install / "modules/libmagumu_mcp_module.so"
            shutil.copy2(options.target / "debug/examples/libmagumu_mcp_module.so",
                         module)
        normal = run(
            [
                "cargo",
                "tree",
                "-p",
                "magumu",
                "-e",
                "normal",
                "--prefix",
                "none",
                "--format",
                "{p}",
            ],
            env,
            ROOT,
            log,
        )
        assert not any(
            line.startswith(("magumu_mcp ", "rmcp ")) for line in normal.splitlines()
        )
        symbols = subprocess.check_output(
            ["nm", "-C", str(install / "magumu")], text=True
        )
        assert "rmcp::" not in symbols and "magumu_mcp::" not in symbols
        document = manifest(install, module)
        home = work / "home"
        home.mkdir()
        env.update(
            HOME=str(home),
            XDG_STATE_HOME=str(home / "state"),
            XDG_CACHE_HOME=str(home / "cache"),
            XDG_CONFIG_HOME=str(home / "config"),
            MCP_MODULE_PATH=str(module),
        )
        run(
            [str(install / "protocol-host"), "--ignored", "--nocapture"], env, work, log
        )
        prefix = "mcp::commands::external_tests::"
        run(
            [
                str(install / "mcp-host"),
                "--ignored",
                "--exact",
                "--nocapture",
                prefix
                + "installed_manifest_commands_model_and_parent_shutdown_eight_rounds",
            ],
            env,
            work,
            log,
        )
        missing = work / "missing"
        missing.mkdir()
        shutil.copy2(install / "mcp-host", missing / "mcp-host")
        shutil.copy2(install / "magumu", missing / "magumu")
        project = work / "project"
        project.mkdir()
        (project / "libmagumu_mcp_module.so").write_bytes(b"project-must-never-load")
        offline(missing / "magumu", env, project, log)
        for error in [
            "OfficialManifestMissing",
            "OfficialModuleMissing",
            "OfficialArtifactMissing",
        ]:
            if error == "OfficialModuleMissing":
                empty = dict(document, modules=[])
                (missing / "release-manifest.json").write_text(json.dumps(empty))
            elif error == "OfficialArtifactMissing":
                (missing / "release-manifest.json").write_text(json.dumps(document))
            env["MCP_EXPECTED_ERROR"] = error
            run(
                [
                    str(missing / "mcp-host"),
                    "--ignored",
                    "--exact",
                    "--nocapture",
                    prefix
                    + "missing_official_module_is_precise_and_has_no_project_fallback",
                ],
                env,
                project,
                log,
            )
        report = {
            "date": "2026-11-30",
            "protocol_rounds": 8,
            "installed_rounds": 8,
            "official_missing_categories": 3,
            "offline_check_schema": True,
            "production_tree_and_symbols_sdk_free": True,
            "host_sha256": digest(install / "mcp-host"),
            "protocol_host_sha256": digest(install / "protocol-host"),
            "production_host_sha256": digest(install / "magumu"),
            "module_sha256": digest(module),
            "temporary_artifacts_removed": True,
            "strict_gates": verified_gates,
        }
    (evidence / "acceptance.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report), flush=True)


if __name__ == "__main__":
    main()
