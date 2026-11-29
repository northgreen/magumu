"""安装候选的隔离运行验证，保持用户配置和运行历史原样。"""

import json
import os
import subprocess
import tempfile
from pathlib import Path

from release_inventory import DistributionError, read_json, verify


def sandbox_environment(sandbox):
    """只授予实际 Schema 与 ABI 探测所需的环境。"""
    return {
        "PATH": os.defpath,
        "HOME": str(sandbox),
        "XDG_CONFIG_HOME": str(sandbox / "config"),
        "XDG_STATE_HOME": str(sandbox / "state"),
        "XDG_CACHE_HOME": str(sandbox / "cache"),
        "TMPDIR": str(sandbox / "native-tmp"),
        "LANG": "C.UTF-8",
    }


def run_candidate(candidate, sandbox, arguments, label):
    """在异目录运行候选命令；错误保持明确阶段，禁止进入切换步骤。"""
    result = subprocess.run(
        [str(candidate / "magumu"), *arguments],
        check=False,
        cwd=sandbox,
        env=sandbox_environment(sandbox),
        capture_output=True,
        timeout=60,
    )
    if result.returncode != 0:
        error = result.stderr.decode("utf-8", errors="replace")[-4096:]
        raise DistributionError(f"{label}：{error}")
    return result


def verified_module_names(raw):
    """在进程输出边界解析完整 ABI 探测结果。"""
    report = json.loads(raw)
    if (
        not isinstance(report, dict)
        or set(report) != {"verified", "modules"}
        or report["verified"] is not True
        or not isinstance(report["modules"], list)
    ):
        raise DistributionError("候选宿主未完成全部发布模块校验")
    names = []
    for module in report["modules"]:
        if not isinstance(module, dict) or not isinstance(module.get("name"), str):
            raise DistributionError("候选宿主返回的模块校验结果无效")
        names.append(module["name"])
    return sorted(names)


def validate_schema(candidate, sandbox):
    """通过真实 Schema 入口确认宿主可以运行并产生有效配置声明。"""
    output = sandbox / "application.schema.json"
    run_candidate(
        candidate,
        sandbox,
        ["config", "schema", "--out", str(output)],
        "候选宿主运行校验失败",
    )
    schema = read_json(output)
    if not isinstance(schema, dict) or not schema:
        raise DistributionError("候选宿主未生成有效 Schema")


def validate_worker(candidate, sandbox):
    """让邻接 worker 实际执行固定小图，严格核对旧协议与完整结果。"""
    result = subprocess.run(
        [str(candidate / "magumu-diagram-worker")],
        input=b"NEXT-DIAGRAM/1\nflowchart LR\n A[Start] --> B[Finish]\n",
        check=False,
        cwd=sandbox,
        env=sandbox_environment(sandbox),
        capture_output=True,
        timeout=10,
    )
    if (
        result.returncode != 0
        or not result.stdout.startswith(b"NEXT-DIAGRAM/1\nOK\n")
        or b"Start" not in result.stdout
        or b"Finish" not in result.stdout
    ):
        error = result.stderr.decode("utf-8", errors="replace")[-4096:]
        raise DistributionError(f"候选 worker 协议校验失败：{error}")


def validate_candidate(candidate):
    """内容、真实宿主、逐模块 ABI 均通过后，安装器才能切换 current。"""
    document = verify(candidate)
    expected = sorted(module["name"] for module in document["modules"])
    with tempfile.TemporaryDirectory(prefix="magumu-install-check-") as raw:
        sandbox = Path(raw)
        (sandbox / "native-tmp").mkdir(mode=0o700)
        validate_schema(candidate, sandbox)
        result = run_candidate(
            candidate,
            sandbox,
            ["modules", "verify"],
            "候选模块 ABI 校验失败",
        )
        if verified_module_names(result.stdout) != expected:
            raise DistributionError("候选宿主未完成全部发布模块校验")
        validate_worker(candidate, sandbox)
    verify(candidate)
