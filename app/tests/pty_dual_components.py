#!/usr/bin/env python3
"""2026：固定产品晚加载正式Deployment，名义输入与真实业务变化闭环"""

import hashlib
import json
import os
from pathlib import Path
import signal
import subprocess
import tempfile

from presentation_terminal import BINARY, ROOT, TARGET, Terminal
from pty_runtime_manager import cleanup

METADATA = r"""
use composition_compat::{
    assembly::AssemblyInstance, portable::assembly::PortableAssembly,
};
use composition_dual_components::{
    Deployment, DeploymentInputs, EchoInputs, GreeterInputs,
};
#[path = "observer.rs"]
mod observer;
fn main() {
    let args = std::env::args().collect::<Vec<_>>();
    let (name, prepared) = if args[1] == "deployment" {
        ("dual-components", Deployment::prepare_portable(DeploymentInputs {
            greeter: GreeterInputs { prefix: args[3].clone() },
            echo: EchoInputs {
                greeter_name: "greeter".into(), suffix: args[4].clone(),
                fail_initialize: false, fail_cleanup: false, with_child: true,
            },
        }).unwrap())
    } else {
        ("dual-observer", observer::Observer::prepare_portable(
            observer::ObserverInputs { path: args[3].clone() },
        ).unwrap())
    };
    let instance = AssemblyInstance {
        definition: Box::new(prepared.definition().clone()),
        inputs: prepared.inputs().clone(),
    };
    // AssemblyInstance自己的Serialize负责名义Record；不能转成Data/Map。
    let mut target = serde_json::to_value(instance).unwrap();
    target["kind"] = "assembly".into();
    println!("{}", serde_json::json!({
        "name": name, "backend": "native", "path": args[2], "target": target,
    }));
}
"""


def build(terminal, root, package, frozen):
    """只编译唯一模块和元数据bin；实际薄入口直接include产品源码"""
    observer = package + "_observer"
    common = f"""[dependencies]
composition_native={{path={json.dumps(str(ROOT / "compat-native"))}}}
composition_compat={{path={json.dumps(str(ROOT / "compat"))}}}
composition_dual_components={{path={json.dumps(str(ROOT / "dual-components"))}}}
serde_json="1"
"""
    (root / "Cargo.toml").write_text(f"""[package]
name="{package}"
version="0.1.0"
edition="2024"
[workspace]
members=["observer"]
[lib]
crate-type=["cdylib"]
path="lib.rs"
[[bin]]
name="{package}_manifest"
path="metadata.rs"
[profile.dev]
debug=0
incremental=false
""" + common)
    (root / "lib.rs").write_text(
        (ROOT / "dual-components-module/src/lib.rs").read_text()
    )
    source = (ROOT / "app/tests/fixtures/dual_observer.rs").read_text()
    # 同源元数据模块和观察cdylib共用声明；doc仍放在独立文件首行。
    (root / "observer.rs").write_text(source)
    (root / "metadata.rs").write_text(METADATA)
    folder = root / "observer"
    folder.mkdir()
    (folder / "Cargo.toml").write_text(f"""[package]
name="{observer}"
version="0.1.0"
edition="2024"
[lib]
crate-type=["cdylib"]
path="lib.rs"
""" + common)
    (folder / "lib.rs").write_text(source + """
fn module() -> composition_native::sdk::Module {
    composition_native::sdk::Module::from_component::<Observer>()
}
composition_native::export_module!(module);
""")
    with (root / "build.log").open("wb") as log:
        process = subprocess.Popen(
            [
                "rtk",
                "proxy",
                "cargo",
                "build",
                "--workspace",
                "--offline",
                "--manifest-path",
                str(root / "Cargo.toml"),
                "--target-dir",
                str(TARGET),
            ],
            stdout=log,
            stderr=log,
            start_new_session=True,
        )
        try:
            terminal.until(
                lambda: process.poll() is not None,
                "正式模块及只读观察者晚编译",
                timeout=180,
            )
        finally:
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()
    assert process.returncode == 0, (root / "build.log").read_text()
    assert hashlib.sha256(BINARY.read_bytes()).hexdigest() == frozen
    return observer


def command(terminal, text, marker):
    """鼠标聚焦生产编辑器，等待草稿后才Enter，避免命令候选吞键"""
    row = (
        next(
            i
            for i, line in enumerate(terminal.visible().splitlines())
            if "Builder ·" in line
        )
        + 2
    )
    terminal.send(f"\x1b[<0;5;{row}M\x1b[<0;5;{row}m")
    terminal.send("\x1b[200~" + text + "\x1b[201~")
    terminal.until(lambda: text in terminal.visible(), "真实命令草稿")
    terminal.send("\r")
    terminal.until(lambda: marker in terminal.visible(), text)


def inventory(terminal):
    """每次真正刷新，不把旧成功提示或旧画面作为这轮状态"""
    command(terminal, "/component list ", "受管组件清单已更新")
    terminal.until(
        lambda: "受管组件" in terminal.visible()
        and "保留代码租约" in terminal.visible()
        and "组件操作" in terminal.visible(),
        "清单正文已准备完成",
    )
    return terminal.visible()


def records(path):
    """读取当前测试自己的证据文件，不读取用户历史"""
    return [json.loads(line) for line in path.read_text().splitlines()]


def manifest(root, package, mode, library, *inputs):
    """正式AssemblyInstance序列化；回读名义根与嵌套Record身份"""
    text = subprocess.check_output(
        [
            str(TARGET / "debug" / (package + "_manifest")),
            mode,
            str(library),
            *inputs,
        ]
    )
    value = json.loads(text)
    if mode == "deployment":
        encoded = json.dumps(value["target"]["inputs"])
        assert "dual.deployment.inputs" in encoded, encoded
        assert "dual.greeter.inputs" in encoded, encoded
        assert "dual.echo.inputs" in encoded, encoded
        assert "$composition_input" in encoded, encoded
    path = root / (mode + ".json")
    path.write_bytes(text)
    return path, value


def observe(terminal, root, package, observer, phase, expected):
    """Manager加载只读消费者，触发正式Echo→Greeter并保留u64精度"""
    output = root / (phase + ".jsonl")
    path, _ = manifest(
        root,
        package,
        "observer",
        TARGET / "debug" / ("lib" + observer + ".so"),
        str(output),
    )
    command(
        terminal, "/component load " + str(path), "组件 dual-observer 已加载"
    )
    terminal.until(output.exists, "真实业务调用证据")
    value = records(output)[0]
    assert value == {
        "event": "observed",
        "text": expected,
        "number": 2**64 - 1,
        "greeter_live": 1,
        "greeter_initializing": 1,
        "echo_live": 0,
        "echo_initialized": 1,
        "child": "host-owned",
    }, value
    command(
        terminal, "/component unload dual-observer", "组件 dual-observer 已退役"
    )
    terminal.until(lambda: len(records(output)) == 2, "观察者真实清理回执")
    assert records(output)[1] == {"event": "released"}
    return records(output)


def run(terminal, root, package, frozen):
    """产品树加载、候选替换、三层业务调用和逆操作全走Manager"""
    observer = build(terminal, root, package, frozen)
    library = TARGET / "debug" / ("lib" + package + ".so")
    path, first_manifest = manifest(
        root, package, "deployment", library, "First:", "!"
    )
    command(
        terminal, "/component load " + str(path), "组件 dual-components 已加载"
    )
    loaded = inventory(terminal)
    first = next(
        line
        for line in loaded.splitlines()
        if "dual-components |" in line and "Active" in line
    )
    assert "native_instances=0" not in first, first
    before = observe(terminal, root, package, observer, "first", "First:PTY!")
    print(
        "FIRST_OBSERVED",
        [
            line.strip()
            for line in inventory(terminal).splitlines()
            if "native_instances=" in line
        ],
    )
    _, second_manifest = manifest(
        root, package, "deployment", library, "Second:", "?"
    )
    command(
        terminal,
        "/component reload dual-components",
        "组件 dual-components 已加载",
    )
    reloaded = inventory(terminal)
    second = next(
        line
        for line in reloaded.splitlines()
        if "dual-components |" in line and "Active" in line
    )
    assert first != second, (first, second)
    after = observe(terminal, root, package, observer, "second", "Second:PTY?")
    print(
        "SECOND_OBSERVED",
        [
            line.strip()
            for line in inventory(terminal).splitlines()
            if "native_instances=" in line
        ],
    )
    command(
        terminal,
        "/component unload dual-components",
        "组件 dual-components 已退役",
    )
    # 代码Scope由退役请求异步回收；反复读取真实清单，不能将成功提示当作释放。
    screens = []

    def code_released():
        screens.append(inventory(terminal))
        return all(
            name + " |" not in screens[-1]
            for name in ("dual-components", "dual-observer")
        )

    terminal.until(code_released, "完整业务退役后代码租约归零", timeout=10)
    unloaded = screens[-1]
    assert "保留代码租约" in unloaded, unloaded
    snapshot = terminal.snapshot()
    assert not snapshot.get("runs") and not snapshot.get("tools"), snapshot
    assert hashlib.sha256(BINARY.read_bytes()).hexdigest() == frozen
    return {
        "date": "2026-11-24",
        "host": str(BINARY),
        "sha256": frozen,
        "host_links_dual_implementation": False,
        "first_manifest": first_manifest,
        "second_manifest": second_manifest,
        "calls": [before, after],
        "first_fiber": first.strip("│ "),
        "second_fiber": second.strip("│ "),
        "screens": {
            "loaded": loaded,
            "reloaded": reloaded,
            "unloaded": unloaded,
        },
        "runs": len(snapshot.get("runs", {})),
        "tools": len(snapshot.get("tools", {})),
    }


def main():
    """不启动模型服务器；隔离HOME/Journal，结束回收唯一编译产物"""
    frozen = hashlib.sha256(BINARY.read_bytes()).hexdigest()
    # 真实产品也必须事先不含待加载的正式业务；元数据bin不是产品宿主。
    symbols = subprocess.check_output(["nm", "-C", str(BINARY)]).decode()
    assert "composition_dual_components::" not in symbols
    with tempfile.TemporaryDirectory(prefix="dual-manager-") as temporary:
        root = Path(temporary)
        package = "dual_pty_" + root.name.replace("-", "_")
        terminal = Terminal(
            root,
            {
                "version": 2,
                "roles": [
                    {
                        "name": "reader",
                        "system_prompt": "LOCAL_ONLY",
                        "tools": [],
                    }
                ],
                "providers": [
                    {
                        "name": "local",
                        "adapter": "openai-chat-completions",
                        "endpoint": "http://127.0.0.1:9/v1/chat/completions",
                        "models": [
                            {
                                "name": "runtime",
                                "model": "local-only",
                                "context_length": 32768,
                                "max_output_tokens": 4096,
                            }
                        ],
                    }
                ],
            },
        )
        try:
            terminal.until(
                lambda: "Builder" in terminal.visible(), "固定产品启动"
            )
            evidence = run(terminal, root, package, frozen)
            terminal.close()
            evidence["terminal_restored"] = True
            destination = os.environ.get("NEXT_DUAL_PTY_EVIDENCE")
            if destination:
                Path(destination).write_text(
                    json.dumps(
                        evidence,
                        ensure_ascii=False,
                        indent=2,
                    )
                )
            print(
                "PASS: 正式Deployment名义Record/真实业务输入变化/"
                "Manager加载替换退役/观察者回执/固定产品哈希/零模型请求"
            )
        finally:
            terminal.dispose()
            cleanup(package)
            cleanup(package + "_observer")


if __name__ == "__main__":
    main()
