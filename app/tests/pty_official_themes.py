"""固定宿主后晚编译官方主题实现，验证真实配色与物理卸载。"""

import hashlib
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import uuid
from pathlib import Path

import presentation_terminal as terminal_support

ROOT = Path(__file__).resolve().parents[2]
TARGET = Path(
    os.environ.get("CARGO_TARGET_DIR", "/home/ictye/Projects/next-agents/target")
)
LOCK = Path("/home/ictye/Projects/.magumu-workspaces/build.lock")


def mapped_images(process):
    """读取 Linux 内核实际映像集合，避免把回执计数当成物理卸载。"""
    lines = Path(f"/proc/{process.pid}/maps").read_text().splitlines()
    return {line.split()[-1] for line in lines if "composition-module-" in line}


def build_module(terminal, directory, name):
    """只编译一个全新薄入口，复用官方唯一主题业务实现。"""
    package = directory / "late-module"
    package.mkdir()
    dependencies = {
        "composition_compat": ROOT / "compat",
        "composition_native": ROOT / "compat-native",
        "magumu_orchestration": ROOT / "orchestration",
        "magumu_tui": ROOT / "tui",
        "magumu_theme_module": ROOT / "theme-module",
    }
    manifest = (
        f'[package]\nname={json.dumps(name)}\nversion="0.1.0"\nedition="2024"\n'
        '[workspace]\nresolver="3"\n[lib]\ncrate-type=["cdylib"]\npath="lib.rs"\n'
        f'[[bin]]\nname="{name}_manifest"\npath="manifest.rs"\n'
        "[profile.dev]\ndebug=0\nincremental=false\n[dependencies]\n"
        'serde_json="1"\n'
    )
    for dependency, path in dependencies.items():
        options = (
            ",default-features=false" if dependency == "magumu_theme_module" else ""
        )
        manifest += f"{dependency}={{path={json.dumps(str(path))}{options}}}\n"
    shutil.copy2(ROOT / "Cargo.lock", package / "Cargo.lock")
    (package / "Cargo.toml").write_text(manifest)
    (package / "lib.rs").write_text(
        "fn module() -> composition_native::sdk::Module {\n"
        " composition_native::sdk::Module::from_component::<\n"
        "  magumu_theme_module::OfficialThemes>()\n}\n"
        "composition_native::export_module!(module);\n"
    )
    (package / "manifest.rs").write_text(
        "use composition_compat::portable::assembly::PortableAssembly;\n"
        "use magumu_orchestration::{ComponentConfig, "
        "ComponentBackend, ComponentTarget};\n"
        "fn main() {\n"
        " let prepared = magumu_theme_module::OfficialThemes::prepare_portable(\n"
        "  magumu_theme_module::OfficialThemesInputs {}).unwrap();\n"
        " let config = ComponentConfig {\n"
        '  name: "late-official-themes".into(),\n'
        "  backend: ComponentBackend::Native, backend_version: 1,\n"
        "  backend_options: serde_json::json!({}), limits: Default::default(),\n"
        "  path: std::env::args().nth(1).unwrap().into(),\n"
        "  target: ComponentTarget::Assembly {\n"
        "   definition: Box::new(prepared.definition().clone()),\n"
        "   inputs: prepared.inputs().clone(), ui: true },\n"
        "  requires: vec![], entry: None,\n"
        " };\n"
        ' println!("{}", serde_json::to_string(&config).unwrap());\n'
        "}\n"
    )
    assert TARGET.resolve() == Path("/home/ictye/Projects/next-agents/target").resolve()
    with (directory / "build.log").open("wb") as output:
        process = subprocess.Popen(
            [
                "flock",
                str(LOCK),
                sys.executable,
                "-c",
                (
                    "import os, shutil, sys; "
                    "assert shutil.disk_usage(os.environ['CARGO_TARGET_DIR']).free >= 10*1024**3; "
                    "os.execvp(sys.argv[1], sys.argv[1:])"
                ),
                "cargo",
                "build",
                "--offline",
                "--manifest-path",
                str(package / "Cargo.toml"),
            ],
            env={
                **os.environ,
                "CARGO_TARGET_DIR": str(TARGET),
                "CARGO_BUILD_JOBS": "1",
                "CARGO_INCREMENTAL": "0",
                "CARGO_PROFILE_DEV_DEBUG": "0",
            },
            stdout=output,
            stderr=output,
            start_new_session=True,
        )
        try:
            terminal.until(
                lambda: process.poll() is not None, "晚编译官方主题薄入口", timeout=1800
            )
        except AssertionError as error:
            raise AssertionError(
                (directory / "build.log").read_text()[-16384:]
            ) from error
        finally:
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGKILL)
            process.wait(timeout=10)
    assert process.returncode == 0, (directory / "build.log").read_text()
    library = TARGET / "debug" / f"lib{name}.so"
    manifest = subprocess.check_output(
        [str(TARGET / "debug" / f"{name}_manifest"), str(library)],
        text=True,
    )
    return library, json.loads(manifest)


def cleanup_module(name):
    """宿主退出后仅清理本夹具唯一包的产物，保留共享依赖。"""
    for parent, pattern in (
        (TARGET / "debug", f"lib{name}.*"),
        (TARGET / "debug", f"{name}_manifest*"),
        (TARGET / "debug/deps", f"*{name}*"),
        (TARGET / "debug/.fingerprint", f"{name}-*"),
    ):
        for path in parent.glob(pattern):
            if path.is_dir():
                shutil.rmtree(path)
            else:
                path.unlink()


def main():
    """最小宿主保持字节固定；晚编译、真实调用、选色与卸载走原组件链。"""
    original = terminal_support.BINARY
    name = "b4_theme_late_" + uuid.uuid4().hex
    try:
        with tempfile.TemporaryDirectory(prefix="magumu themes 中文 ") as temporary:
            directory = Path(temporary)
            host = directory / "fixed-host"
            host.mkdir()
            executable = host / "magumu"
            shutil.copy2(original, executable)
            shutil.copy2(original.with_name("magumu-diagram-worker"), host)
            digest = hashlib.sha256(executable.read_bytes()).hexdigest()
            assert b"#dc8a78" not in executable.read_bytes(), "宿主仍含 Latte 色表"
            terminal_support.BINARY = executable
            workspace = directory / "workspace"
            workspace.mkdir()
            config = {
                "roles": [{"name": "reader", "system_prompt": "local", "tools": []}],
                "providers": [],
                "theme": {"theme": "frappe", "color_mode": "truecolor"},
            }
            terminal = terminal_support.Terminal(workspace, config)
            try:
                terminal.until(
                    lambda: "Builder" in terminal.visible(), "固定最小宿主启动"
                )
                assert not mapped_images(terminal.process)
                library, definition = build_module(terminal, directory, name)
                assert hashlib.sha256(executable.read_bytes()).hexdigest() == digest
                manifest = directory / "themes.json"
                manifest.write_text(
                    json.dumps(definition)
                )
                for _ in range(3):
                    terminal.command(
                        "/component load " + json.dumps(str(manifest), ensure_ascii=False),
                        "已加载",
                    )
                    images = mapped_images(terminal.process)
                    assert images, "实际主题映像尚未装载"
                    baseline = terminal.color("Builder")
                    terminal.command("/theme select latte", "主题 latte")
                    terminal.until(
                        lambda baseline=baseline: terminal.color("Builder") != baseline,
                        "扩展主题实际改变 paint",
                    )
                    terminal.command("/component unload late-official-themes", "已退役")
                    terminal.until(
                        lambda baseline=baseline: terminal.color("Builder") == baseline,
                        "宿主最小配色恢复",
                    )
                    terminal.until(
                        lambda images=images: (
                            not (mapped_images(terminal.process) & images)
                        ),
                        "主题动态库物理卸载",
                    )
                assert not terminal.snapshot().get("runs"), "选色操作产生了 Run"
                assert hashlib.sha256(executable.read_bytes()).hexdigest() == digest
                terminal.close()
                print("PASS: 固定宿主/晚编译官方主题/真实paint/三轮物理卸载/零Run")
            finally:
                terminal.dispose()
    finally:
        terminal_support.BINARY = original
        cleanup_module(name)


if __name__ == "__main__":
    main()
