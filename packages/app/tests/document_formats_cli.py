"""隔离安装真实宿主与Reader，验证Schema、来源CLI、摘要及错误出口。"""

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import install as installer
from release_inventory import verify, write_manifest


def run(binary, sandbox, args, success=True):
    """只授予沙箱目录，有限等待真实进程退出。"""
    environment = {
        "PATH": os.defpath,
        "HOME": str(sandbox),
        "XDG_CONFIG_HOME": str(sandbox / "config"),
        "XDG_STATE_HOME": str(sandbox / "state"),
        "XDG_CACHE_HOME": str(sandbox / "cache"),
        "TMPDIR": str(sandbox / "native-tmp"),
        "LANG": "C.UTF-8",
    }
    result = subprocess.run(
        [str(binary), *args],
        check=False,
        cwd=sandbox,
        env=environment,
        capture_output=True,
        timeout=45,
        text=True,
    )
    assert (result.returncode == 0) == success, result.stderr
    # 每个正常及错误出口分别确认退役，避免后续调用掩盖残留来源。
    images = sorted(
        path.name for path in
        (sandbox / "native-tmp").glob("composition-module-*.so")
    )
    assert not images, (args, result.returncode, images, result.stderr)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--artifacts", type=Path, required=True)
    parser.add_argument("--frozen-fixture", action="store_true")
    options = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="magumu-formats-cli-") as raw:
        root = Path(raw)
        sandbox = root / "sandbox"
        sandbox.mkdir()
        (sandbox / "native-tmp").mkdir()
        release = root / "release"
        (release / "modules").mkdir(parents=True)
        library = "libmagumu_document_formats_module.so"
        for name in ("magumu", "magumu-diagram-worker"):
            shutil.copy2(options.artifacts / name, release / name)
        # 固定宿主验收输入是显式冻结平铺夹具；Cargo产物使用examples目录。
        module_root = (options.artifacts if options.frozen_fixture
                       else options.artifacts / "examples")
        shutil.copy2(module_root / library, release / "modules" / library)
        (release / "runtime.lock").touch()
        modules = [
            {
                "name": "magumu_document_formats_module",
                "role": "document-reader",
                "path": "modules/" + library,
                "interface": {
                    "namespace": "composition",
                    "name": "component_module",
                    "major": 1,
                },
            }
        ]
        write_manifest(release, modules)
        verify(release)
        # 同一正式安装器实际执行Schema、逐模块业务探测及worker验证。
        prefix = root / "prefix"
        installer.install(release, prefix)
        binary = prefix / "bin/magumu"
        schema = run(binary, sandbox, ["config", "schema", "--component", "documents"])
        assert (
            json.loads(schema.stdout)["properties"]["optional_formats"]["type"]
            == "boolean"
        )
        global_root = sandbox / "config/magumu"
        global_root.mkdir(parents=True)
        project = sandbox / "project"
        (project / ".git").mkdir(parents=True)
        config = sandbox / "config.json"
        config.write_text(json.dumps({
            "roles": [{
                "name": "reader",
                "system_prompt": "local",
                "tools": [],
            }],
            "providers": [],
            "documents": {"optional_formats": True},
        }), encoding="utf-8")
        arguments = [
            "--config",
            str(config),
            "--workspace",
            str(project),
            "--instruction-sources",
            "--memory",
            "--no-log",
        ]
        for index, extension in enumerate(
            (
                "md",
                "markdown",
                "mdown",
                "mkdn",
                "org",
                "textile",
                "rdoc",
                "creole",
                "wiki",
                "mediawiki",
                "rst",
                "asciidoc",
                "adoc",
                "asc",
                "pod",
            )
        ):
            text = f"原文{extension} {chr(0x4E00 + index)} éλ\r\n@literal\n"
            raw_text = text.encode("utf-8")
            path = global_root / ("AGENTS." + extension)
            path.write_bytes(raw_text)
            output = run(binary, sandbox, arguments)
            assert path.name in output.stdout, output.stdout
            assert hashlib.sha256(raw_text).hexdigest() in output.stdout
            path.unlink()
        # 未批准项目的无效编码来源保持隔离；批准后明确报错并真实关闭。
        source = project / "AGENTS.rst"
        source.write_bytes(b"\xff")
        run(binary, sandbox, arguments)
        denied = run(binary, sandbox, [*arguments, "--trust-project"], success=False)
        assert "Configuration(" in denied.stderr, denied.stderr
        assert str(source) + ":1:1 pointer=" in denied.stderr, denied.stderr
        assert "invalid UTF-8" in denied.stderr, denied.stderr
        source.unlink()
        if hasattr(os, "mkfifo"):
            os.mkfifo(source)
            failed = run(
                binary, sandbox, [*arguments, "--trust-project"], success=False
            )
            assert "NotRegularFile" in failed.stderr, failed.stderr
            source.unlink()
        # Schema完全离线：临时移走模块仍可导出；业务来源查询必须拒绝。
        installed_root = binary.resolve().parent
        module = installed_root / "modules" / library
        hidden = module.with_suffix(".hidden")
        module.rename(hidden)
        try:
            run(binary, sandbox, ["config", "schema", "--component", "documents"])
            run(binary, sandbox, arguments, success=False)
        finally:
            hidden.rename(module)
        remaining = list((sandbox / "native-tmp").iterdir())
        assert not remaining, [path.name for path in remaining]
        installer.uninstall(prefix)
        assert not binary.exists()
    print("formats CLI + official install/schema/metadata/hash/errors/shutdown: passed")


if __name__ == "__main__":
    main()
