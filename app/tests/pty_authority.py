#!/usr/bin/env python3
"""2026：真实PTY+回环HTTP，固定宿主后编译未知native后端及混合深层Assembly"""

import fcntl
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import hashlib
import json
import os
from pathlib import Path
import pty
import select
import signal
import shutil
import struct
import subprocess
import tempfile
import termios
import threading
import time
import pyte

ROOT = Path(__file__).resolve().parents[2]
TARGET = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
BINARY = Path(os.environ.get("NEXT_AGENTS_BIN", TARGET / "debug/next-agents"))


class Model(BaseHTTPRequestHandler):
    """只返回本地固定回复并记录请求，便于断言迁移没有重放前台工作。"""

    requests = []

    def log_message(self, format: str, *args: object) -> None:
        pass

    def do_POST(self):
        self.requests.append(
            json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        )
        body = (
            "data: "
            + json.dumps(
                {
                    "choices": [
                        {
                            "delta": {"content": "AUTHORITY_HTTP_ONCE"},
                            "finish_reason": "stop",
                        }
                    ]
                }
            )
            + "\n\ndata: [DONE]\n\n"
        ).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def contract(name):
    """构造夹具公开契约；身份和Shape与实际加载模块一同校验。"""
    namespace, name = name.split(".", 1)
    return {
        "interface": {"namespace": namespace, "name": name, "major": 1},
        "types": {},
        "methods": {"get": {"arguments": [], "output": {"kind": "String"}}},
    }


def definition(name, backend, source, provides, requires=None, children=None):
    """显式描述混合Assembly的工厂、输入和子树，不授予额外能力。"""
    return {
        "name": name,
        "factory": {
            "backend": backend,
            "version": 2 if backend == "lua" else 1,
            "source": source,
            "backend_options": {},
            "limits": {
                "instructions": None,
                "wall_time_ms": None,
                "memory_bytes": None,
                "restricted_globals": False,
                "no_stdout": True,
            },
        },
        "input": {"kind": "String"},
        "types": {},
        "requires": requires or [],
        "provides": provides,
        "children": children or [],
    }


def main():
    """固定宿主映像后晚编译候选，经PTY验证迁移和撤权并回收测试产物。"""
    server = ThreadingHTTPServer(("127.0.0.1", 0), Model)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    with tempfile.TemporaryDirectory(
        prefix="next-authority-2026-"
    ) as temporary:
        root = Path(temporary)
        # 测试自己的固定宿主映像；共享target允许其他工作树更新app产物
        binary = root / "fixed-host"
        shutil.copy2(BINARY, binary)
        before = hashlib.sha256(binary.read_bytes()).hexdigest()
        state = root / "state"
        journal = root / "journal.jsonl"
        config = {
            "version": 2,
            "roles": [
                {
                    "name": "implementer",
                    "system_prompt": "local test",
                    "tools": [],
                    "write": False,
                    "execute": False,
                }
            ],
            "providers": [
                {
                    "name": "local",
                    "adapter": "openai-chat-completions",
                    "endpoint": f"http://127.0.0.1:{server.server_port}/v1/chat/completions",
                    "models": [
                        {
                            "name": "test",
                            "model": "test",
                            "context_length": 65536,
                            "max_output_tokens": 1024,
                        }
                    ],
                }
            ],
        }
        config_path = root / "config.json"
        config_path.write_text(json.dumps(config))
        master, slave = pty.openpty()
        original = termios.tcgetattr(slave)
        fcntl.ioctl(
            slave, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 160, 0, 0)
        )
        screen = pyte.Screen(160, 40)
        stream = pyte.ByteStream(screen)
        output = bytearray()

        def child():
            os.setsid()
            fcntl.ioctl(0, termios.TIOCSCTTY, 0)

        process = subprocess.Popen(
            [
                str(binary),
                "--config",
                str(config_path),
                "--workspace",
                temporary,
                "--journal",
                str(journal),
                "--log-dir",
                str(root / "logs"),
                "--log-level",
                "debug",
            ],
            stdin=slave,
            stdout=slave,
            stderr=slave,
            preexec_fn=child,
            env={
                **os.environ,
                "TERM": "xterm-256color",
                "XDG_STATE_HOME": str(state),
                "XDG_CONFIG_HOME": str(root / "config"),
                "XDG_CACHE_HOME": str(root / "cache"),
            },
        )

        def visible():
            return "\n".join(
                "".join(screen.buffer[y][x].data for x in range(screen.columns))
                for y in range(screen.lines)
            )

        def pump():
            if select.select([master], [], [], 0.03)[0]:
                try:
                    data = os.read(master, 65536)
                    output.extend(data)
                    stream.feed(data)
                except OSError:
                    pass

        def until(check, label, timeout=20):
            """持续处理真实终端，超时和宿主提前退出均附当前画面失败。"""
            deadline = time.monotonic() + timeout
            while time.monotonic() < deadline:
                pump()
                if check():
                    return
                if process.poll() is not None:
                    raise AssertionError(
                        (label, process.returncode, visible(), output[-3000:])
                    )
            logs = [
                path.read_text()[-16000:]
                for path in (root / "logs").glob("*.jsonl")
            ]
            raise AssertionError((label, visible(), output[-3000:], logs))

        def command(text, marker):
            os.write(master, (text + "\r").encode())
            until(lambda: marker in visible(), text)

        def build(arguments):
            # 整个脚本由外层flock保护；内部Cargo不能重复拿同一锁
            # 同一target中的独立manifest会复用其他jj工作树指纹，强制本树根模块刷新
            for module in [
                "core",
                "compat",
                "compat-native",
                "host",
                "agent",
                "tui",
            ]:
                os.utime(ROOT / module / "src/lib.rs", None)
            build = subprocess.Popen(
                ["cargo", *arguments],
                cwd=ROOT,
                env={**os.environ, "CARGO_TARGET_DIR": str(TARGET)},
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
            )
            while build.poll() is None:
                pump()
            stdout, stderr = build.communicate()
            assert build.returncode == 0, (stdout, stderr)
            assert hashlib.sha256(binary.read_bytes()).hexdigest() == before

        try:
            until(lambda: "NEXT / AGENTS" in visible(), "固定宿主先启动")
            command("http probe", "AUTHORITY_HTTP_ONCE")
            assert len(Model.requests) == 1
            package = root / "backend"
            package.mkdir()
            manifest = f"""[package]
name="authority_late_backend"
version="0.1.0"
edition="2024"
[lib]
crate-type=["cdylib"]
path="lib.rs"
[[bin]]
name="authority_contract"
path="contract.rs"
[dependencies]
composition_compat={{path={json.dumps(str(ROOT / "compat"))}}}
composition_native={{path={json.dumps(str(ROOT / "compat-native"))}}}
next_tui={{path={json.dumps(str(ROOT / "tui"))}}}
serde_json="1"
[profile.dev]
debug=0
incremental=false
"""
            (package / "Cargo.toml").write_text(manifest)
            (package / "lib.rs").write_text(
                (ROOT / "app/tests/fixtures/assembly_backend.rs").read_text()
            )
            (package / "contract.rs").write_text(
                'fn main() { println!("{}", serde_json::to_string(&next_tui::components::command_registry::contract()).unwrap()); }'
            )
            build(
                [
                    "build",
                    "--offline",
                    "--manifest-path",
                    str(package / "Cargo.toml"),
                ]
            )
            commands_contract = json.loads(
                subprocess.check_output(
                    [str(TARGET / "debug/authority_contract")]
                )
            )
            suffix = ".dylib" if os.uname().sysname == "Darwin" else ".so"
            backend_path = root / "backend.json"
            backend_path.write_text(
                json.dumps(
                    {
                        "name": "unknown-backend",
                        "backend": "native",
                        "path": str(
                            TARGET
                            / "debug"
                            / ("libauthority_late_backend" + suffix)
                        ),
                        "target": {
                            "kind": "backend",
                            "language": "fixture",
                            "version": 1,
                        },
                    }
                )
            )
            command(
                "/component load " + str(backend_path),
                "组件 unknown-backend 已加载",
            )
            build(["build", "-p", "composition_language_lua"])
            lua_path = root / "lua.json"
            lua_path.write_text(
                json.dumps(
                    {
                        "name": "lua-backend",
                        "backend": "native",
                        "path": str(
                            TARGET
                            / "debug"
                            / ("libcomposition_language_lua" + suffix)
                        ),
                        "target": {
                            "kind": "backend",
                            "language": "lua",
                            "version": 2,
                        },
                    }
                )
            )
            command(
                "/component load " + str(lua_path), "组件 lua-backend 已加载"
            )
            native_contract = contract("app.native_child")
            lua_contract = contract("app.lua_grandchild")
            grand_source = """return function(ctx,input)
                local function list(values)
                    return setmetatable(values, {__composition_list=true})
                end
                local native=ctx:require('app.native_child/v1')
                local commands=ctx:require('ui.commands/v3')
                local handler=ctx:object(ctx:describe('ui.command_handler/v2'), {
                    invoke=function()
                        local notice=ctx:variant('ui.command.execution/v2','Notice', {
                            _0=native:get()..' + Lua:'..input
                        })
                        return ctx:variant('Result','ok',notice)
                    end
                })
                commands:register(ctx:record('ui.command.description/v3', {
                    syntax=ctx:record('ui.command.syntax/v1', {
                        routes=list({ctx:record('ui.command.route/v1', {
                            arguments=list({ctx:record('ui.command.argument_spec/v1', {
                                id='正文',optional=true,
                                kind=ctx:variant('ui.command.argument_kind/v1','RawTail', {
                                    attachments=false
                                })
                            })}),
                            options=list({}),
                            placement=ctx:variant('ui.command.option_placement/v1','Anywhere',{})
                        })})
                    }),
                    name='/fullassembly',usage='[正文]',description='混合真实孙图',
                    shortcut=ctx:variant('Option','none',nil),generation=ctx:integer('0',false)
                }),handler)
                return ctx:object(ctx:describe('app.lua_grandchild/v1'), {get=function() return input end})
            end"""
            grand = {
                "definition": definition(
                    "mixed-grandchild",
                    "lua",
                    grand_source,
                    [lua_contract],
                    [commands_contract, native_contract],
                ),
                "inputs": "grandchild-input",
            }
            native = {
                "definition": definition(
                    "mixed-native",
                    "fixture",
                    json.dumps(native_contract),
                    [native_contract],
                    children=[grand],
                ),
                "inputs": "child-input",
            }
            source = "return function(ctx,input) return ctx:object(ctx:describe('app.full_root/v1'), {get=function() return input end}) end"
            root_definition = definition(
                "mixed-root",
                "lua",
                source,
                [contract("app.full_root")],
                children=[native],
            )
            full = {
                "name": "full-assembly",
                "backend": "lua",
                "backend_version": 2,
                "path": "unused",
                "target": {
                    "kind": "assembly",
                    "definition": root_definition,
                    "inputs": "root-input",
                    "ui": True,
                },
            }
            full_path = root / "full.json"
            full_path.write_text(json.dumps(full))
            command(
                "/component trust " + str(full_path), "已明确批准 full-assembly"
            )
            saved = json.loads(
                (state / "next-agents/component-trust.json").read_text()
            )
            assert str(full_path.resolve()) in saved["full_product"]
            command(
                "/component load " + str(full_path), "组件 full-assembly 已加载"
            )
            command(
                "/fullassembly probe",
                "Native:child-input + Lua:grandchild-input",
            )

            full["target"]["definition"]["factory"][
                "source"
            ] = "return function(ctx,input) error('candidate_atomic_failure') end"
            full_path.write_text(json.dumps(full))
            command(
                "/component reload full-assembly", "candidate_atomic_failure"
            )
            command(
                "/fullassembly probe",
                "Native:child-input + Lua:grandchild-input",
            )
            command("/component revoke full-assembly", "已撤销 full-assembly")
            command("/fullassembly probe", "CapabilityRevoked")
            saved = json.loads(
                (state / "next-agents/component-trust.json").read_text()
            )
            assert not saved["full_product"]
            assert (
                len(Model.requests) == 1
            ), "装配/失败替换/撤权不能重放Run或HTTP"
            assert hashlib.sha256(binary.read_bytes()).hexdigest() == before
            os.write(master, b"\x04")
            until(lambda: process.poll() is not None, "退出并排空清理")
            assert process.returncode == 0
            assert termios.tcgetattr(slave) == original
            print(
                json.dumps(
                    {
                        "ok": True,
                        "fixed_host_sha256": before,
                        "http_requests": len(Model.requests),
                        "mixed_depth": 3,
                        "trust_persisted_and_revoked": True,
                        "failed_reload_old_command_live": True,
                    },
                    ensure_ascii=False,
                )
            )
        finally:
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()
            os.close(master)
            os.close(slave)
    server.shutdown()


if __name__ == "__main__":
    main()
