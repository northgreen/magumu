"""独立编译的 Rust 业务采样目标；构建阶段始终位于采样之外。"""

import argparse
import hashlib
import json
import os
from pathlib import Path
import signal
import subprocess
import tempfile

from performance_scenarios import atomic_json


def collect(probe, app_digest, profile):
    """执行已冻结测试映像并验证拥有型输出及线程回收。"""
    probe = Path(probe).resolve(strict=True)
    digest = hashlib.sha256(probe.read_bytes()).hexdigest()
    with tempfile.TemporaryDirectory(prefix="magumu-perf-native-") as tmp:
        destination = Path(tmp) / "business.json"
        environment = {
            **os.environ,
            "MAGUMU_BASELINE_OUTPUT": str(destination),
            "MAGUMU_BASELINE_BINARY_SHA256": app_digest,
            "MAGUMU_BASELINE_PROFILE": profile,
            "MAGUMU_BASELINE_SAMPLES": "100",
        }
        process = subprocess.Popen(
            [str(probe), "--ignored", "--exact", "managed_business_hotpaths"],
            env=environment,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            start_new_session=True,
        )
        try:
            stdout, stderr = process.communicate(timeout=180)
        except BaseException:
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            process.communicate()
            raise
        if process.returncode != 0:
            raise RuntimeError(
                f"native sampling failed {process.returncode}: "
                f"{(stdout + stderr).decode(errors='replace')[-4000:]}"
            )
        result = json.loads(destination.read_text())
    if hashlib.sha256(probe.read_bytes()).hexdigest() != digest:
        raise AssertionError("native probe changed during measurement")
    if result.get("status") != "pass":
        raise AssertionError(f"native correctness failed: {result}")
    result["probe_sha256"] = digest
    return result


def main():
    """适配与 PTY 同一业务合同，单独建立计算热路径的基线。"""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--probe", type=Path, required=True)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--build-profile", default="dev")
    options = parser.parse_args()
    digest = hashlib.sha256(options.binary.read_bytes()).hexdigest()
    code = 0
    try:
        result = collect(options.probe, digest, options.build_profile)
        # 业务候选允许换映像，probe摘要归结果证据，场景身份保持操作语义。
        result["native_probe_sha256"] = result.pop("probe_sha256")
        if hashlib.sha256(options.binary.read_bytes()).hexdigest() != digest:
            raise AssertionError("business binary changed during measurement")
    except (Exception, KeyboardInterrupt) as error:
        code = 130 if isinstance(error, KeyboardInterrupt) else 4
        result = {
            "schema_version": 1, "status": "error",
            "correctness": {"passed": False},
            "error": {"type": type(error).__name__, "message": str(error)},
        }
    atomic_json(options.output, result)
    return code


def interrupted(_signum, _frame):
    """把终止请求转为可展开finally的异常，先回收独立probe进程组。"""
    raise KeyboardInterrupt


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, interrupted)
    raise SystemExit(main())
