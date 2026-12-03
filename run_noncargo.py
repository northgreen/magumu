#!/usr/bin/env python3
"""2026 年隔离串行非 Cargo 入口矩阵；默认只生成清单。"""

import argparse
import ast
import fcntl
import hashlib
import importlib.util
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent
RESULTS = Path("/tmp/magumu-remediation-results-20261202/fixtures")
TARGET = Path("/home/ictye/Projects/next-agents/target")
BUILD_LOCK = Path("/home/ictye/Projects/.magumu-workspaces/build.lock")
HELPERS = {
    "performance_fixture_selftest",
    "model_fixture",
    "presentation_terminal",
    "performance_tool",
    "performance_analysis",
    "performance_prefix",
    "performance_provider",
    "performance_ui_capture",
    "performance_ui_fixture",
    "performance_ui_scenarios",
    "graphical_images",
}
DELEGATED = {"performance_ui", "performance_chain"}
BINARY_ONLY_OVERRIDES = {"pty_smoke", "pty_packaged_diagram"}
# Parameters refer to different artifacts; a TUI test executable is not a host.
ENTRY_ARGUMENTS = {
    "pty_document_formats": ["--binary", "{binary}"],
    "document_formats_cli": ["--frozen-fixture", "--artifacts", "{artifacts}"],
    "pty_editor_conflict": ["{tui_test}"],
    "pty_diagram": ["{fixture}"],
}
# 逐一核对实际 Cargo 调用及锁位置；未知入口保持 blocked。
INTERNAL_LOCKS = {
    "pty_official_themes": "pty_official_themes.py:84 flock BUILD_LOCK",
    "optional_linkage": "optional_linkage.py:50 flock LOCK",
    "run_external": "run_external.py:58 build_lock 包围构建",
    "packaged_diagram": "app/package.sh:26-31 自行 flock 共享锁",
    "packaged_presentation": "app/package.sh:26-31 自行 flock 共享锁；"
                             "PTY阶段私有锁仅在临时副本重定向到共享锁",
}
OUTER_LOCKS = {
    "pty_authority", "pty_components", "pty_conversation",
    "pty_dual_components", "pty_presentation", "pty_runtime_manager",
    "dev_run", "pty_dev_run",
}
PACKAGING = {
    "packaged_diagram",
    "packaged_presentation",
    "optional_linkage",
    "dev_run",
    "pty_dev_run",
    "run_external",
}
UNIT_STATIC = {
    "distribution_inventory", "distribution_build_contract", "dev_run_contract",
    "package_paths", "test_check_line_length", "check_line_length",
}


def digest(path):
    """绑定矩阵对应的实际源码字节。"""
    return hashlib.sha256(path.read_bytes()).hexdigest()


def source_paths():
    """枚举测试和规则入口；fixture/helper 保留排除记录。"""
    paths = list((ROOT / "app/tests").rglob("*.py"))
    paths += list((ROOT / "app/tests").glob("*.sh"))
    paths += list((ROOT / "scripts").glob("*.py"))
    paths += [
        ROOT / "tui/tests/pty_diagram.py",
        ROOT / "mcp-protocol/tests/run_external.py",
    ]
    return sorted(set(paths))


def imports_and_text(path, seen=None):
    """递归检查本地 Python helper，避免遗漏间接 Cargo 调用。"""
    seen = set() if seen is None else seen
    if path in seen:
        return "", set(), {}
    seen.add(path)
    text = path.read_text()
    fingerprints = {str(path.relative_to(ROOT)): digest(path)}
    modules = set()
    if path.suffix != ".py":
        return text, modules, fingerprints
    tree = ast.parse(text)
    for node in ast.walk(tree):
        names = []
        if isinstance(node, ast.Import):
            names = [alias.name for alias in node.names]
        elif isinstance(node, ast.ImportFrom) and node.module:
            names = [node.module]
        for name in names:
            modules.add(name.split(".")[0])
            local = path.parent / (name.replace(".", "/") + ".py")
            if local.is_file():
                more, deps, hashes = imports_and_text(local, seen)
                text += "\n" + more
                modules |= deps
                fingerprints.update(hashes)
    return text, modules, fingerprints


def inventory():
    """静态发现与真实依赖探测，绝不导入测试模块。"""
    rows = []
    tools = {
        name: shutil.which(name)
        for name in (
            "bwrap",
            "sway",
            "wl-copy",
            "wl-paste",
            "kitty",
            "grim",
            "pwsh",
            "flock",
            "cargo",
            "ast-grep",
            "rtk",
            "nm",
        )
    }
    for path in source_paths():
        text, modules, hashes = imports_and_text(path)
        name = path.stem
        relative = str(path.relative_to(ROOT))
        excluded = name in HELPERS or "fixtures" in path.parts
        main = "__main__" in path.read_text() or path.suffix == ".sh"
        excluded |= not main
        build = bool(
            re.search(
                r"[\"\']cargo[\"\']|cargo build|"
                r"package\.sh|package\.ps1",
                text,
            )
        )
        if name in UNIT_STATIC or name in BINARY_ONLY_OVERRIDES:
            build = False  # 静态合同使用受控替身；入口脚本在私有目录执行。
        category = "build-package" if build else "frozen-binary"
        if name in PACKAGING:
            category = "build-package"
        if name in UNIT_STATIC:
            category = "unit-static"
        if name in DELEGATED:
            category = "delegated-performance"
        if excluded:
            category = "excluded-helper"
        command = [sys.executable, str(path)]
        if path.suffix == ".sh":
            command = ["/bin/sh", str(path)]
        reason = ""
        status = "pending-freeze"
        if excluded:
            reason, status = "helper/fixture，交由实际入口调用", "excluded"
        elif name in DELEGATED:
            reason, status = "专门性能代理负责，禁止重复采样", "delegated"
        elif name == "graphical_images":
            reason, status = "由 isolated_images 私有显示会话调用", "excluded"
        dependencies = []
        if "pyte" in modules:
            dependencies.append("python:pyte")
        if name == "package_paths":
            dependencies.append("pwsh")
        if name == "isolated_images":
            dependencies += ["sway", "wl-copy", "wl-paste"]
        if build:
            dependencies += ["cargo", "flock"]
        missing = [
            dep
            for dep in dependencies
            if (
                importlib.util.find_spec(dep[7:]) is None
                if dep.startswith("python:")
                else not tools.get(dep)
            )
        ]
        if missing and status == "pending-freeze":
            reason, status = "依赖探测缺失: " + ", ".join(missing), "blocked"
        lock_policy = "none"
        lock_evidence = "binary/static 入口无需构建锁"
        if category == "build-package":
            if name in INTERNAL_LOCKS:
                lock_policy = "internal"
                lock_evidence = INTERNAL_LOCKS[name]
            elif name in OUTER_LOCKS:
                lock_policy = "outer"
                lock_evidence = "已核对入口 Cargo 调用无共享锁重入"
            else:
                status = "blocked"
                reason = "构建入口锁策略尚未核验，禁止自动套用外层锁"
        if name in {"packaged_diagram", "packaged_presentation"}:
            for extra in ("app/package.sh", "app/build_lock.py"):
                hashes[extra] = digest(ROOT / extra)
        if name in {"packaged_diagram", "packaged_presentation", "dev_run",
                    "pty_dev_run", "dev_run_contract", "package_paths",
                    "document_formats_cli", "local_install",
                    "distribution_inventory", "distribution_build_contract"}:
            for extra in ("app/distribution.json", "app/distribution_build.py",
                          "app/distribution_contract.py", "app/release_inventory.py",
                          "scripts/dev-run"):
                hashes[extra] = digest(ROOT / extra)
        rows.append(
            dict(
                name=name,
                path=relative,
                command=command,
                parameters=ENTRY_ARGUMENTS.get(name, []),
                environment=["HOME", "XDG_CONFIG_HOME", "XDG_STATE_HOME",
                             "XDG_CACHE_HOME", "USER", "MAGUMU_BIN"],
                artifact_dependencies=(
                    ["tui_test"] if name == "pty_editor_conflict"
                    else ["host", "worker", "document_reader.so"]
                    if name == "document_formats_cli" else ["host"]
                    if category == "frozen-binary" else []
                ),
                prerequisite_status=status,
                business_status="untested",
                category=category,
                requires_build_or_install=(
                    category == "build-package" or name == "local_install"
                ),
                platform="linux-posix"
                if ("pty" in modules or "fcntl" in modules)
                else "cross-platform",
                timeout_s=3600 if category == "build-package" else 300,
                safety={
                    "network": "bwrap --unshare-net，仅私有回环 fixture",
                    "filesystem": "宿主源码只读；构建组使用临时源码副本；"
                                  "临时 HOME/XDG/PI/TMPDIR",
                    "dependencies": dependencies,
                    "source_sha256": hashes,
                    "lock": lock_policy,
                    "lock_evidence": lock_evidence,
                    "review": "sandbox-required",
                },
                skip_reason=reason,
                status=status,
                duplicate_of=(
                    "Cargo workspace MCP gates；external 含独立晚加载"
                    if name == "run_external"
                    else "打包验收含 Cargo 编译；运行行为单独验证"
                    if name.startswith("packaged_")
                    else None
                ),
            )
        )
    # AST 规则入口也属于非 Cargo 工具链。
    for name, command in [
        ("ast-grep-test", ["ast-grep", "test"]),
        (
            "ast-grep-scan",
            [
                "ast-grep",
                "scan",
                "--filter",
                "^rust-component-inline-control-flow$",
                "--report-style",
                "short",
            ],
        ),
    ]:
        rows.append(
            dict(
                name=name,
                path="sgconfig.yml",
                command=command,
                category="unit-static",
                parameters=[],
                environment=["HOME", "USER"],
                artifact_dependencies=[],
                prerequisite_status=(
                    "pending-freeze" if tools["ast-grep"] else "blocked"
                ),
                business_status="untested",
                requires_build_or_install=False,
                platform="linux",
                timeout_s=180,
                safety={
                    "network": "private-loopback",
                    "filesystem": "read-only",
                    "source_sha256": {"sgconfig.yml": digest(ROOT / "sgconfig.yml")},
                    "dependencies": ["ast-grep"],
                    "lock": "none",
                },
                skip_reason="" if tools["ast-grep"] else "which ast-grep: missing",
                status="pending-freeze" if tools["ast-grep"] else "blocked",
            )
        )
    return dict(
        generated_year=2026,
        root=str(ROOT),
        target=str(TARGET),
        build_lock=str(BUILD_LOCK),
        dependency_evidence=tools,
        prior_research={
            "id": "perf-test-inventory",
            "expected_candidates": 72,
            "available": False,
            "reason": "按主线程指示以本地入口核验；83 条含 helper/新增入口，"
                      "原72候选差异无需等待研究结果",
        },
        entries=rows,
        policy="只生成矩阵；执行须显式 --run 和主线程冻结/Cargo退出凭据",
    )


def save_inventory(document):
    RESULTS.mkdir(parents=True, exist_ok=True)
    (RESULTS / "noncargo_inventory.json").write_text(
        json.dumps(document, ensure_ascii=False, indent=2) + "\n"
    )
    lines = [
        "#+title: 2026 非 Cargo 可运行矩阵",
        "",
        "源码为独立 workspace；本轮只有静态清单和语法自测",
        "本地入口核验为准；83 条含 helper/新增入口，原72候选非执行阻塞",
        "性能 UI/chain 交由专门代理；helper 保留排除证据",
        "构建分组在性能采样退出后显式启用，使用同一个共享 target",
        "官方 themes 已授权共享 target，使用脚本内部锁",
        "内部锁脚本由脚本持有构建锁，启动器只持有串行会话锁",
        "Cargo 重复覆盖只记录关系，运行通过须有本次日志证据",
        "",
        "| name | path | category | status | timeout | reason |",
        "|-",
    ]
    for row in document["entries"]:
        lines.append(
            "| {name} | {path} | {category} | {status} | "
            "{timeout_s} | {skip_reason} |".format(**row)
        )
    lines += [
        "",
        "* 真实依赖探测",
        "#+begin_src json",
        json.dumps(document["dependency_evidence"], indent=2),
        "#+end_src",
        "",
        "* 启动契约",
        "默认执行只生成矩阵；--self-test 仅验证启动器",
        "--run --freeze-ready PATH --binary PATH --group frozen",
        "凭据 JSON: binary_sha256, cargo_exited=true, "
        "performance_idle=true（构建分组要求）",
        "--release 可配置完整冻结发布物；--fixture 配置图表 fixture",
        "--group build 在性能样本退出后运行动态模块和打包入口",
        "bwrap 缺失或命名空间权限失败会逐项标 blocked",
        "全部 unittest skip 单独标 all-skipped；从未视为通过",
        "graphical_images 为 isolated_images 可选分支，"
        "设置 --graphical 后由私有显示调用",
        "主 workspace 源码为只读；仅构建分组允许写共享 target",
        "构建组在 /tmp 复制源码并映射到原 workspace 路径，"
        "package.sh touch 仅作用于副本；结束后删除副本",
        "锁策略按具名入口显式核验；未知策略 blocked，拒绝猜测加锁",
        "packaged_presentation 的 PTY 阶段锁在临时副本改为共享锁；"
        "两阶段分别拿锁，原脚本字节保持原样",
        "--group binary-only 仅运行 frozen-binary 类，"
        "--group frozen 还包含静态检查与排除记录",
        "HOME/XDG/PI/TMPDIR 每项独立，环境从固定白名单创建",
    ]
    (RESULTS / "inventory.org").write_text("\n".join(lines) + "\n")


def isolated_environment(base, args):
    """从白名单构造环境，用户密钥、代理、显示与 SSH 均无继承入口。"""
    env = {
        "PATH": "/usr/bin:/bin",
        "LANG": "C.UTF-8",
        "USER": "magumu-fixture",
        "LOGNAME": "magumu-fixture",
        "TERM": "xterm-256color",
        "PYTHONDONTWRITEBYTECODE": "1",
        "CARGO_TARGET_DIR": str(TARGET),
        "CARGO_NET_OFFLINE": "true",
        "CARGO_INCREMENTAL": "0",
        "CARGO_PROFILE_DEV_DEBUG": "0",
        "CARGO_PROFILE_TEST_DEBUG": "0",
        "CARGO_BUILD_JOBS": "1",
    }
    for key, folder in {
        "HOME": "home",
        "XDG_CONFIG_HOME": "config",
        "XDG_STATE_HOME": "state",
        "XDG_CACHE_HOME": "cache",
        "XDG_DATA_HOME": "data",
        "XDG_RUNTIME_DIR": "runtime",
        "PI_CODING_AGENT_DIR": "pi",
        "PI_HOME": "pi-home",
        "TMPDIR": "tmp",
        "TMP": "tmp",
        "TEMP": "tmp",
    }.items():
        path = base / folder
        path.mkdir(mode=0o700, exist_ok=True)
        env[key] = str(path)
    env["MAGUMU_BIN"] = str(args.binary)
    env["MAGUMU_TEST_BINARY"] = str(args.binary)
    if args.trust_synthetic:
        # 包装层仅对本项临时目录授予一次信任，保留冻结安装本体。
        wrapper_dir = base / "trusted-bin"
        wrapper_dir.mkdir()
        for path in args.binary.parent.iterdir():
            if path.name != "magumu":
                (wrapper_dir / path.name).symlink_to(path)
        wrapper = wrapper_dir / "magumu"
        wrapper.write_text(
            "#!/usr/bin/python3\nimport os,sys\n"
            "from pathlib import Path\n"
            "a=sys.argv[1:]\n"
            "if '--workspace' in a and '--trust-project' not in a "
            "and '--restrict-project' not in a:\n"
            " p=Path(a[a.index('--workspace')+1]).resolve()\n"
            " if p.is_relative_to(Path(" + repr(str(base)) + ")) "
            "or p.is_relative_to(Path('/tmp')):\n"
            "  a.append('--trust-project')\n"
            "os.execv(" + repr(str(args.binary)) + ", ["
            + repr(str(args.binary)) + ",*a])\n"
        )
        wrapper.chmod(0o700)
        env["MAGUMU_BIN"] = str(wrapper)
        env["MAGUMU_TEST_BINARY"] = str(wrapper)
    if args.release:
        env["MAGUMU_TEST_RELEASE"] = str(args.release)
    if args.graphical:
        env["MAGUMU_IMAGE_SCREENSHOT"] = str(base / "screenshot.png")
    return env


def command_for(row, args, base):
    command = list(row["command"])
    if row["name"] == "pty_document_formats":
        command += ["--binary", str(args.binary)]
    if row["name"] == "pty_editor_conflict":
        test = getattr(args, "tui_test", None)
        if test is None:
            raise ValueError("缺少编译后的 TUI 测试 executable: --tui-test")
        if test.resolve() == args.binary.resolve():
            raise ValueError("--tui-test 必须为独立 TUI 测试 executable")
        if not test.is_file() or not os.access(test, os.X_OK):
            raise ValueError("TUI 测试 executable 缺失或无法执行")
        if digest(test) == digest(args.binary):
            raise ValueError("--tui-test 与 host 字节相同")
        command.append(str(test))
    if row["name"] == "document_formats_cli":
        artifacts = base / "formats-artifacts"
        artifacts.mkdir()
        for name in ("magumu", "magumu-diagram-worker"):
            if not (args.binary.parent / name).is_file():
                raise ValueError("缺少冻结安装产物: " + name)
            (artifacts / name).symlink_to(args.binary.parent / name)
        library = "libmagumu_document_formats_module.so"
        reader = args.binary.parent / "modules" / library
        if not reader.is_file():
            reader = args.binary.parent / library
        if not reader.is_file():
            raise ValueError("缺少冻结 Reader: " + library)
        (artifacts / library).symlink_to(reader)
        command += ["--frozen-fixture", "--artifacts", str(artifacts)]
    if row["name"] == "pty_diagram":
        if not args.fixture:
            raise ValueError("缺少已冻结 diagram_fixture: --fixture")
        command.append(str(args.fixture))
    if row["name"] == "run_external":
        command += [
            "--target",
            str(TARGET),
            "--lock",
            str(BUILD_LOCK),
            "--evidence",
            str(base / "mcp-evidence"),
        ]
    if row["name"] == "local_install" and not args.release:
        raise ValueError("缺少完整发布物: --release")
    return command


def sandbox_command(row, command, env, base, args):
    """只读宿主、私有网络和临时 /tmp；构建缓存按分组授权。"""
    bwrap = shutil.which("bwrap")
    if not bwrap:
        raise ValueError("which bwrap: missing，隔离尚未得到验证")
    argv = [
        bwrap,
        "--die-with-parent",
        "--unshare-net",
        "--unshare-pid",
        "--ro-bind",
        "/",
        "/",
        "--proc",
        "/proc",
        "--dev",
        "/dev",
        "--bind",
        str(base / "tmp"),
        "/tmp",
        "--ro-bind",
        str(ROOT),
        str(ROOT),
        "--bind",
        str(base),
        str(base),
    ]
    mounts = {args.binary.parent, args.release, args.fixture,
              getattr(args, "tui_test", None)} - {None}
    for path in mounts:
        argv += ["--ro-bind", str(path), str(path)]
    if row["category"] == "build-package":
        if row["safety"]["lock"] not in {"internal", "outer"}:
            raise ValueError("构建锁策略未知，禁止执行")
        if shutil.disk_usage(base).free < 10 * 1024**3:
            raise ValueError("构建需要至少10GiB空闲空间")
        # 副本保持相同 namespace 路径，Cargo 仍复用唯一共享 target。
        # 原始 .git 指向只读 common-dir，任何源码 touch 均落在副本。
        source = base / "source"
        shutil.copytree(
            ROOT, source, symlinks=True,
            ignore=shutil.ignore_patterns(
                "target", ".jj", "__pycache__", ".ruff_cache"),
        )
        if row["name"] == "packaged_presentation":
            wrapper = source / row["path"]
            old = "flock /tmp/magumu-integration-cargo.lock"
            text = wrapper.read_text()
            if text.count(old) != 1:
                raise ValueError("打包包装层锁形态变化，须重新核验")
            wrapper.write_text(text.replace(old, "flock " + str(BUILD_LOCK)))
        argv += [
            "--bind", str(source), str(ROOT),
            "--bind",
            str(TARGET),
            str(TARGET),
            "--bind",
            str(BUILD_LOCK),
            str(BUILD_LOCK),
        ]
        # Cargo 缓存只读、离线；工作空间和依赖源码亦为只读。
        env["CARGO_HOME"] = "/home/ictye/.cargo"
        env["RUSTUP_HOME"] = "/home/ictye/.rustup"
        env["PATH"] += ":/home/ictye/.cargo/bin"
        env["MAGUMU_BUILD_LOCK"] = str(BUILD_LOCK)
    rtk = shutil.which("rtk")
    if rtk:
        env["PATH"] += ":" + str(Path(rtk).parent)
    if command[0] == "ast-grep":
        command = [shutil.which("ast-grep") or "ast-grep", *command[1:]]
    return argv + ["--chdir", str(ROOT), "--", *command]


def classify(code, text, timed_out):
    """全部跳过与零项 unittest 均独立报告。"""
    if timed_out:
        return "timeout"
    if code:
        if "bwrap:" in text:
            return "blocked"
        return "failed"
    match = re.search(r"Ran (\d+) tests?", text)
    skipped = re.search(r"OK \(skipped=(\d+)\)", text)
    if match and int(match[1]) == 0:
        return "zero-tests"
    if match and skipped and int(match[1]) == int(skipped[1]):
        return "all-skipped"
    if match:
        return "passed"
    return "untested"


def execute_one(row, args):
    """每项隔离检查、状态日志和整组超时回收，异常交由上层继续。"""
    started = time.monotonic()
    result = dict(
        name=row["name"],
        path=row["path"],
        attempt=time.time_ns(),
        source_sha256=row["safety"]["source_sha256"],
        prerequisite_status="blocked",
        business_status="untested",
        attempted=False,
        business_covered=False,
        status="blocked",
        exitcode=None,
        elapsed_s=0,
        log=None,
        skips=[],
        timeout=False,
        timeout_s=row["timeout_s"],
        trust_synthetic=args.trust_synthetic,
    )
    if row["status"] in {"excluded", "delegated", "blocked"}:
        result.update(status=row["status"], skips=[row["skip_reason"]],
                      prerequisite_status=row["status"])
        return result
    base = Path(tempfile.mkdtemp(prefix=row["name"] + "-", dir=RESULTS / "isolated"))
    log = RESULTS / "logs" / (row["name"] + ".log")
    if log.exists():
        previous = log.with_name(
            row["name"] + ".previous-" + str(time.time_ns()) + ".log")
        shutil.copy2(log, previous)
        result["originalfailure"] = str(previous)
    result["log"] = str(log)
    try:
        for relative, expected in row["safety"]["source_sha256"].items():
            if digest(ROOT / relative) != expected:
                raise ValueError("源码变更，须重新生成矩阵: " + relative)
        if digest(args.binary) != args.frozen_hash:
            raise ValueError("冻结 binary 摘要发生变化")
        env = isolated_environment(base, args)
        command = command_for(row, args, base)
        result["entry_command"] = command
        command = sandbox_command(row, command, env, base, args)
        result["command"] = command
        lock = None
        if row["category"] == "build-package" and row["safety"]["lock"] == "outer":
            lock = BUILD_LOCK.open("a")
            fcntl.flock(lock, fcntl.LOCK_EX)
        try:
            with log.open("wb") as stream:
                process = subprocess.Popen(
                    command,
                    env=env,
                    stdout=stream,
                    stderr=subprocess.STDOUT,
                    start_new_session=True,
                )
                result.update(attempted=True, prerequisite_status="ready")
                timed_out = False
                try:
                    code = process.wait(timeout=row["timeout_s"])
                except subprocess.TimeoutExpired:
                    timed_out = True
                    code = None
                finally:
                    # 即使脚本正常退出，也回收同组残留服务。
                    try:
                        os.killpg(process.pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass
                    process.wait()
            text = log.read_text(errors="replace")
            result.update(
                status=classify(code, text, timed_out),
                exitcode=code,
                timeout=timed_out,
                skips=re.findall(r".*skip.*", text, re.IGNORECASE),
            )
            result["business_status"] = result["status"]
            if result["status"] == "blocked":
                result["prerequisite_status"] = "blocked"
                result["business_status"] = "untested"
            result["business_covered"] = result["business_status"] == "passed"
        finally:
            if lock:
                lock.close()
    except (OSError, ValueError) as error:
        result["skips"] = [str(error)]
    finally:
        result["elapsed_s"] = round(time.monotonic() - started, 3)
        shutil.rmtree(base)
    return result


def self_test():
    """只检查本脚本与纯分类逻辑，完全避开待测入口。"""
    compile(Path(__file__).read_text(), __file__, "exec")
    assert classify(0, "Ran 3 tests\nOK (skipped=3)", False) == "all-skipped"
    assert classify(0, "Ran 0 tests\nOK", False) == "zero-tests"
    assert classify(1, "", False) == "failed"
    assert classify(None, "", True) == "timeout"
    assert classify(0, "Ran 2 tests\nOK (skipped=1)", False) == "passed"
    assert classify(0, "", False) == "untested"
    document = inventory()
    rows = {row["name"]: row for row in document["entries"]}
    for name in BINARY_ONLY_OVERRIDES:
        assert rows[name]["category"] == "frozen-binary"
        assert rows[name]["safety"]["lock"] == "none"
    for name in INTERNAL_LOCKS:
        assert rows[name]["safety"]["lock"] == "internal"
    for name in OUTER_LOCKS:
        assert rows[name]["safety"]["lock"] == "outer"
    assert not (set(INTERNAL_LOCKS) & OUTER_LOCKS)
    binary = [row for row in rows.values()
              if row["category"] == "frozen-binary"]
    assert binary
    assert len(rows) >= len(binary)
    assert all(row["safety"]["lock"] == "none" for row in binary)
    wrapper = (ROOT / "app/tests/packaged_presentation.sh").read_text()
    assert wrapper.count("flock /tmp/magumu-integration-cargo.lock") == 1
    report = {
        "syntax": "passed", "classification": "passed",
        "entries": len(rows), "binary_only_entries": len(binary),
        "suite_executions": 0, "cargo_executions": 0,
        "binary_prerequisites": {
            "local_install": "--release 指定完整冻结安装目录",
            "pty_diagram": "--fixture 指定冻结 diagram_fixture",
        },
    }
    RESULTS.mkdir(parents=True, exist_ok=True)
    (RESULTS / "noncargo-launcher-selftest.json").write_text(
        json.dumps(report, ensure_ascii=False, indent=2) + "\n"
    )
    print("binary-only 入口数:", len(binary))
    print("启动器语法与纯逻辑自测通过；测试套件执行次数=0")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--run", action="store_true")
    parser.add_argument("--self-test", action="store_true")
    parser.add_argument("--binary", type=Path)
    parser.add_argument("--release", type=Path)
    parser.add_argument("--fixture", type=Path)
    parser.add_argument("--tui-test", type=Path)
    parser.add_argument("--freeze-ready", type=Path)
    parser.add_argument(
        "--group", choices=["frozen", "binary-only", "build"],
        default="frozen",
    )
    parser.add_argument("--only", action="append", default=[])
    parser.add_argument("--graphical", action="store_true")
    parser.add_argument("--trust-synthetic", action="store_true")
    args = parser.parse_args()
    if args.self_test:
        self_test()
        return
    if not args.run:
        document = inventory()
        save_inventory(document)
        print("矩阵已保存，入口记录数:", len(document["entries"]))
        return
    if not args.binary or not args.freeze_ready:
        parser.error("--run 要求 --binary 和主线程 --freeze-ready 凭据")
    args.binary = args.binary.resolve(strict=True)
    if args.release:
        args.release = args.release.resolve(strict=True)
    if args.fixture:
        args.fixture = args.fixture.resolve(strict=True)
    if args.tui_test:
        args.tui_test = args.tui_test.resolve(strict=True)
    ready = json.loads(args.freeze_ready.read_text())
    args.frozen_hash = digest(args.binary)
    if ready.get("binary_sha256") != args.frozen_hash:
        parser.error("冻结凭据摘要与 binary 不匹配")
    if ready.get("cargo_exited") is not True:
        parser.error("主线程尚未确认 Cargo 退出")
    if args.group == "build" and ready.get("performance_idle") is not True:
        parser.error("构建分组需要 performance_idle=true")
    document = json.loads((RESULTS / "noncargo_inventory.json").read_text())
    (RESULTS / "isolated").mkdir(exist_ok=True)
    (RESULTS / "logs").mkdir(exist_ok=True)
    with (RESULTS / "noncargo-session.lock").open("a") as session:
        fcntl.flock(session, fcntl.LOCK_EX | fcntl.LOCK_NB)
        for row in document["entries"]:
            if (args.group == "binary-only"
                    and row["category"] != "frozen-binary"):
                continue
            build = row["category"] == "build-package"
            if build != (args.group == "build"):
                continue
            if args.only and row["name"] not in args.only:
                continue
            print("等待/运行:", row["name"], flush=True)
            result = execute_one(row, args)
            with (RESULTS / "noncargo-status.jsonl").open("a") as stream:
                stream.write(json.dumps(result, ensure_ascii=False) + "\n")
            print(result["name"], result["status"], flush=True)


if __name__ == "__main__":
    main()
