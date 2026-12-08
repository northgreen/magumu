"""真实Cargo共享target回归，临时源码和产物在结束时回收。"""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from distribution_build import build


def create_workspace(root, marker):
    """相同包身份配不同正文，模拟旧mtime的JJ工作区切换。"""
    (root / "packages/app").mkdir(parents=True)
    (root / "Cargo.toml").write_text(
        '[workspace]\nresolver="3"\n'
        'members=["packages/path_probe","packages/other"]\n'
        '[profile.dev]\ndebug=0\nincremental=true\n'
    )
    package = root / "packages/path_probe"
    (package / "src").mkdir(parents=True)
    (package / "Cargo.toml").write_text(
        '[package]\nname="path_probe"\nversion="0.1.0"\n'
        'edition="2024"\n'
    )
    other = root / "packages/other"
    (other / "src").mkdir(parents=True)
    (other / "Cargo.toml").write_text(
        '[package]\nname="side_probe"\nversion="0.1.0"\nedition="2024"\n'
    )
    (other / "src/main.rs").write_text('fn main() { println!("side"); }\n')
    os.utime(other / "src/main.rs", (1_000_000, 1_000_000))
    specification = {
        "format": 2,
        "build_targets": [
            {"package": "path_probe", "kind": "bin", "name": "path_probe"},
            {"package": "side_probe", "kind": "bin", "name": "side_probe"},
        ],
        "binaries": ["path_probe", "side_probe"],
        "modules": [],
        "module_manifests": [],
        "resources": [],
        "documents": [],
        "generated": [],
    }
    (root / "packages/app/distribution.json").write_text(
        json.dumps(specification)
    )
    replace_source(root, marker)


def replace_source(root, marker):
    """回拨源码mtime，要求内容校验识别变化。"""
    source = root / "packages/path_probe/src/main.rs"
    source.write_text(f'fn main() {{ println!("{marker}"); }}\n')
    os.utime(source, (1_000_000, 1_000_000))


def check(
    root, target, marker, warm=False, unchanged_other=False,
    unchanged_main=False,
):
    """运行真实二进制，热构建额外断言入口mtime保持原值。"""
    source = root / "packages/path_probe/src/main.rs"
    before = source.stat().st_mtime_ns
    other = root / "packages/other/src/main.rs"
    other_before = other.stat().st_mtime_ns
    started = time.perf_counter()
    build(root, "dev")
    elapsed = time.perf_counter() - started
    suffix = ".exe" if os.name == "nt" else ""
    actual = subprocess.check_output(
        [str(target / "debug" / ("path_probe" + suffix))], text=True
    ).strip()
    assert actual == marker, (actual, marker)
    side = subprocess.check_output(
        [str(target / "debug" / ("side_probe" + suffix))], text=True
    ).strip()
    assert side == "side", side
    if warm or unchanged_main:
        assert source.stat().st_mtime_ns == before
    if warm or unchanged_other:
        assert other.stat().st_mtime_ns == other_before
    print(
        f"build {root.name}: {elapsed:.3f}s, warm={warm}", flush=True,
    )


def check_external_package(root, target, marker, external_marker):
    """外部Cargo只改一个包时，纠正该包并保留旁包的入口时间。"""
    replace_source(root, external_marker)
    (root / "packages/path_probe/src/main.rs").touch()
    subprocess.run(
        ["cargo", "build", "--offline", "-p", "path_probe"],
        cwd=root, check=True,
    )
    # 同路径恢复原内容和旧mtime，包摘要相同仍须纠正外部编出的二进制。
    replace_source(root, marker)
    check(root, target, marker, unchanged_other=True)
    check(root, target, marker, warm=True)

    # 仅检查旁包也会改动产物，主包入口应继续保持热缓存状态。
    subprocess.run(
        ["cargo", "check", "--offline", "-p", "side_probe"],
        cwd=root, check=True,
    )
    check(root, target, marker, unchanged_main=True)
    check(root, target, marker, warm=True)


def check_shared_configuration(root, target, marker):
    sources = [root / "packages/path_probe/src/main.rs",
               root / "packages/other/src/main.rs"]
    before = [source.stat().st_mtime_ns for source in sources]
    config = root / ".cargo/config.toml"
    config.parent.mkdir()
    config.write_text("[build]\njobs=1\n")
    check(root, target, marker)
    assert all(
        source.stat().st_mtime_ns > timestamp
        for source, timestamp in zip(sources, before)
    )


def main():
    """覆盖回切、旧mtime修改、外部Cargo写入及连续热构建。"""
    with tempfile.TemporaryDirectory(prefix="magumu-build-cache-") as raw:
        base = Path(raw)
        target = base / "target"
        roots = [base / "a", base / "b"]
        markers = [os.urandom(8).hex() for _ in range(5)]
        previous = os.environ.get("CARGO_TARGET_DIR")
        os.environ["CARGO_TARGET_DIR"] = str(target)
        try:
            for root, marker in zip(roots, markers):
                create_workspace(root, marker)
            check(roots[0], target, markers[0])
            check(roots[0], target, markers[0], warm=True)
            check(roots[1], target, markers[1])
            check(roots[0], target, markers[0])
            replace_source(roots[0], markers[2])
            check(roots[0], target, markers[2], unchanged_other=True)
            check(roots[0], target, markers[2], warm=True)
            check_shared_configuration(roots[0], target, markers[2])
            check_external_package(
                roots[0], target, markers[2], markers[4],
            )
            replace_source(roots[1], markers[3])
            (roots[1] / "src/main.rs").touch()
            subprocess.run(
                ["cargo", "build", "--offline"], cwd=roots[1], check=True
            )
            check(roots[0], target, markers[2])
            check(roots[0], target, markers[2], warm=True)
        finally:
            if previous is None:
                os.environ.pop("CARGO_TARGET_DIR", None)
            else:
                os.environ["CARGO_TARGET_DIR"] = previous
    print("PASS: 双包选择刷新、共享配置、工作区回切、旧mtime、外部Cargo与热缓存")


if __name__ == "__main__":
    main()
