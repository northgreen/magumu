"""独立编译的 Rust 业务采样目标；构建阶段始终位于采样之外。"""

import argparse
import hashlib
import json
import os
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from performance_scenarios import atomic_json


def wait_with_progress(process, stdout, stderr, timeout):
    """Drain progress through owned files; inherited pipes never hold exit open."""
    deadline = time.monotonic() + timeout
    offset = 0
    while True:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise subprocess.TimeoutExpired(process.args, timeout)
        try:
            process.wait(timeout=min(1, remaining))
        except subprocess.TimeoutExpired:
            pass
        data = os.pread(stderr.fileno(), 65536, offset)
        if data:
            offset += len(data)
            print(data.decode(errors="replace"), end="", file=sys.stderr,
                  flush=True)
        if process.poll() is not None:
            break
    stdout.seek(0)
    stderr.seek(0)
    return stdout.read(), stderr.read()


def collect(probe, app_digest, profile,
            test_name="managed_business_hotpaths", samples=100, timeout=1800):
    """执行已冻结测试映像并验证拥有型输出及线程回收。"""
    probe = Path(probe).resolve(strict=True)
    digest = hashlib.sha256(probe.read_bytes()).hexdigest()
    with (
        tempfile.TemporaryDirectory(prefix="magumu-perf-native-") as tmp,
        tempfile.TemporaryFile() as captured_out,
        tempfile.TemporaryFile() as captured_error,
    ):
        destination = Path(tmp) / "business.json"
        environment = {
            **os.environ,
            "MAGUMU_BASELINE_OUTPUT": str(destination),
            "MAGUMU_BASELINE_BINARY_SHA256": app_digest,
            "MAGUMU_BASELINE_PROFILE": profile,
            "MAGUMU_BASELINE_SAMPLES": str(samples),
        }
        process = subprocess.Popen(
            [str(probe), "--ignored", "--exact", test_name,
             "--nocapture", "--test-threads=1"],
            env=environment,
            stdout=captured_out,
            stderr=captured_error,
            start_new_session=True,
        )
        try:
            stdout, stderr = wait_with_progress(
                process, captured_out, captured_error, timeout
            )
        except BaseException:
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            process.wait()
            raise
        if process.returncode != 0:
            if destination.is_file():
                failed = json.loads(destination.read_text())
                if failed.get("status") == "error":
                    return failed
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
    parser.add_argument("--test-name", default="managed_business_hotpaths")
    parser.add_argument("--samples", type=int, default=100)
    parser.add_argument("--timeout", type=int, default=1800)
    options = parser.parse_args()
    if not 100 <= options.samples <= 1000:
        parser.error("--samples must be in 100..1000")
    if not 1 <= options.timeout <= 7200:
        parser.error("--timeout must be in 1..7200 seconds")
    digest = hashlib.sha256(options.binary.read_bytes()).hexdigest()
    code = 0
    try:
        result = collect(options.probe, digest, options.build_profile,
                         options.test_name, options.samples, options.timeout)
        if result.get("status") != "pass":
            code = 4
        # 业务候选允许换映像，probe摘要归结果证据，场景身份保持操作语义。
        result["native_probe_sha256"] = result.pop("probe_sha256", None)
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
