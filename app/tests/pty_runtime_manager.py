#!/usr/bin/env python3
"""2026：固定实际产品，晚编译完整原生装配，经Manager真实命令替换/退役"""

import hashlib
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import tempfile
import threading

from presentation_terminal import BINARY, ROOT, TARGET, Terminal


class Model(BaseHTTPRequestHandler):
    """仅本地模型；装配管理不得重放模型请求"""

    requests = []

    def log_message(self, *_args):
        pass

    def do_POST(self):
        self.requests.append(
            json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        )
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        event = {"choices": [{"delta": {"content": "RUNTIME_MODEL_OK"}}]}
        self.wfile.write(("data: " + json.dumps(event) + "\n\n").encode())
        self.wfile.write(
            b'data: {"choices":[{"delta":{},"finish_reason":"stop"}]}\n\n'
        )
        self.wfile.write(b"data: [DONE]\n\n")
        self.wfile.flush()


def cleanup(package):
    """只回收当前唯一包的库、元数据可执行程序及fingerprint"""
    for base in [
        TARGET / "debug",
        TARGET / "debug/deps",
        TARGET / "debug/.fingerprint",
    ]:
        for path in base.iterdir():
            name = path.name.removeprefix("lib")
            if not (
                name == package + "_manifest"
                or name.startswith(package + ".")
                or name.startswith(package + "-")
                or name.startswith(package + "_manifest-")
                or name.startswith(package + "_manifest.")
            ):
                continue
            if path.is_dir():
                shutil.rmtree(path)
            else:
                path.unlink()


def compile_module(terminal, root, package, digest):
    """宿主启动后才构建；同源二进制只输出声明，不安装组件"""
    source = (ROOT / "app/tests/fixtures/runtime_manager.rs").read_text()
    source = source.replace("//!", "//")
    (root / "lib.rs").write_text(source + """
fn module() -> composition_native::sdk::Module {
    composition_native::sdk::Module::from_component::<RuntimePanel>()
}
composition_native::export_module!(module);
""")
    (root / "metadata.rs").write_text(source + """
fn main() {
    let label = std::env::args().nth(1).unwrap();
    let prepared = RuntimePanel::prepare_portable(label.clone()).unwrap();
    println!("{}", serde_json::json!({
        "name": "late-runtime", "backend": "native",
        "path": std::env::args().nth(2).unwrap(),
        "target": {"kind": "assembly", "definition": prepared.definition(),
            "inputs": label, "ui": false}
    }));
}
""")
    (root / "Cargo.toml").write_text(f"""[package]
name={json.dumps(package)}
version="0.1.0"
edition="2024"
[lib]
crate-type=["cdylib"]
path="lib.rs"
[[bin]]
name="{package}_manifest"
path="metadata.rs"
[dependencies]
composition_native={{path={json.dumps(str(ROOT / "compat-native"))}}}
composition_compat={{path={json.dumps(str(ROOT / "compat"))}}}
serde_json="1"
[profile.dev]
debug=0
incremental=false
""")
    with (root / "build.log").open("wb") as output:
        build = subprocess.Popen(
            [
                "rtk",
                "proxy",
                "cargo",
                "build",
                "--offline",
                "--manifest-path",
                str(root / "Cargo.toml"),
                "--target-dir",
                str(TARGET),
            ],
            stdout=output,
            stderr=output,
            start_new_session=True,
        )
        try:
            terminal.until(
                lambda: build.poll() is not None,
                "宿主运行中晚编译",
                timeout=180,
            )
        finally:
            if build.poll() is None:
                os.killpg(build.pid, signal.SIGTERM)
                try:
                    build.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    os.killpg(build.pid, signal.SIGKILL)
                    build.wait()
    assert build.returncode == 0, (root / "build.log").read_text()
    assert hashlib.sha256(BINARY.read_bytes()).hexdigest() == digest
    return TARGET / "debug" / ("lib" + package + ".so")


def main():
    """真实SSE一次，原生装配load/reload/unload，记录固定hash和VT画面"""
    Model.requests = []
    server = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    frozen = hashlib.sha256(BINARY.read_bytes()).hexdigest()
    evidence = {
        "date": "2026-11-24",
        "host": str(BINARY),
        "sha256": frozen,
        "screens": {},
    }
    try:
        with tempfile.TemporaryDirectory(
            prefix="runtime-manager-"
        ) as temporary:
            root = Path(temporary)
            package = "runtime_pty_" + root.name.replace("-", "_")
            terminal = Terminal(
                root,
                {
                    "version": 2,
                    "roles": [
                        {
                            "name": "reader",
                            "system_prompt": "LOCAL_RUNTIME",
                            "tools": [],
                        }
                    ],
                    "providers": [
                        {
                            "name": "local",
                            "adapter": "openai-chat-completions",
                            "endpoint": (
                                f"http://127.0.0.1:{server.server_port}"
                                "/v1/chat/completions"
                            ),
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
                    lambda: "Builder" in terminal.visible(), "固定产品已启动"
                )
                terminal.send("\x17i")
                terminal.send("\x1b[200~runtime local verification\x1b[201~")
                terminal.until(
                    lambda: "runtime local verification" in terminal.visible(),
                    "真实输入",
                )
                terminal.send("\r")
                terminal.until(
                    lambda: "RUNTIME_MODEL_OK" in terminal.visible(),
                    "真实本地SSE",
                )
                terminal.until(
                    lambda: len(terminal.snapshot().get("runs", {})) == 1
                    and all(
                        run["state"] == "Completed"
                        for run in terminal.snapshot()["runs"].values()
                    ),
                    "任务完成",
                )
                library = compile_module(terminal, root, package, frozen)
                manifest = root / "component.json"

                def write_manifest(label):
                    metadata = subprocess.check_output(
                        [
                            str(TARGET / "debug" / (package + "_manifest")),
                            label,
                            str(library),
                        ]
                    )
                    manifest.write_bytes(metadata)

                def command(text, marker):
                    row = (
                        next(
                            i
                            for i, line in enumerate(
                                terminal.visible().splitlines()
                            )
                            if "Builder · local/runtime" in line
                        )
                        + 2
                    )
                    terminal.send(f"\x1b[<0;5;{row}M\x1b[<0;5;{row}m")
                    terminal.send("\x1b[200~" + text + "\x1b[201~")
                    terminal.until(
                        lambda: text in terminal.visible(), "命令草稿可见"
                    )
                    terminal.send("\r")
                    terminal.until(lambda: marker in terminal.visible(), text)

                def inventory_line():
                    return next(
                        (
                            line.strip("│ ")
                            for line in terminal.visible().splitlines()
                            if "late-runtime |" in line and "Active" in line
                        ),
                        "",
                    )

                write_manifest("RuntimeOne")
                command(
                    "/component load " + str(manifest),
                    "组件 late-runtime 已加载",
                )
                command("/component list ", "受管组件清单已更新")
                terminal.until(
                    lambda: inventory_line(), "Manager真实原生树Active"
                )
                first = inventory_line()
                evidence["screens"]["loaded"] = terminal.visible()
                evidence["first"] = first
                write_manifest("RuntimeTwo")
                command(
                    "/component reload late-runtime", "组件 late-runtime 已加载"
                )
                command("/component list ", "受管组件清单已更新")
                terminal.until(
                    lambda: inventory_line() and inventory_line() != first,
                    "候选切换并退役旧树",
                )
                second = inventory_line()
                evidence["second"] = second
                evidence["screens"]["reloaded"] = terminal.visible()
                command(
                    "/component unload late-runtime", "组件 late-runtime 已退役"
                )
                command("/component list ", "受管组件清单已更新")
                terminal.until(
                    lambda: "保留代码租约" in terminal.visible()
                    and "late-runtime |" not in terminal.visible(),
                    "真实卸载",
                )
                after = terminal.snapshot()
                assert len(after["runs"]) == 1 and not after["tools"]
                assert len(Model.requests) == 1
                assert hashlib.sha256(BINARY.read_bytes()).hexdigest() == frozen
                evidence.update(
                    {
                        "http_requests": len(Model.requests),
                        "runs": len(after["runs"]),
                        "tools": len(after["tools"]),
                        "unchanged_sha256": frozen,
                    }
                )
                evidence["screens"]["unloaded"] = terminal.visible()
                terminal.close()
                evidence["terminal_restored"] = True
                destination = os.environ.get("NEXT_RUNTIME_PTY_EVIDENCE")
                if destination:
                    Path(destination).write_text(
                        json.dumps(evidence, ensure_ascii=False, indent=2)
                    )
                print(
                    "PASS: 固定产品SHA256/真实本地SSE/"
                    "Manager完整原生装配load+reload+unload/无重放/终端恢复"
                )
            finally:
                terminal.dispose()
                cleanup(package)
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=2)


if __name__ == "__main__":
    main()
