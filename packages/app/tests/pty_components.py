#!/usr/bin/env python3
"""固定app已启动后才编译未知原生模块，验证实际模型/面板/命令加载与替换"""

import hashlib
import json
import os
from pathlib import Path
import pty
import select
import shutil
import signal
import struct
import subprocess
import tempfile
import termios
import time
import tomllib
import fcntl
import pyte
from model_fixture import scripted_model

ROOT = Path(__file__).resolve().parents[3]
PACKAGES_ROOT = ROOT / "packages"
COMMON = Path(
    subprocess.check_output(
        [
            "git",
            "-C",
            str(ROOT),
            "rev-parse",
            "--path-format=absolute",
            "--git-common-dir",
        ],
        text=True,
    ).strip()
)
TARGET = Path(os.environ.get("CARGO_TARGET_DIR", COMMON.parent / "target"))
BINARY = Path(os.environ.get("MAGUMU_BIN", TARGET / "debug/magumu"))


def inherit_component_lock(package, name, pump):
    """继承根锁的依赖身份；完整解析仅裁剪无关包并加入顶层包。"""
    root_lock = ROOT / "Cargo.lock"
    shutil.copyfile(root_lock, package / "Cargo.lock")
    # 解析写回独立包的锁；等待期间继续驱动宿主终端。
    with tempfile.TemporaryFile() as log:
        metadata = subprocess.Popen(
            [
                "cargo",
                "metadata",
                "--offline",
                "--format-version",
                "1",
                "--manifest-path",
                str(package / "Cargo.toml"),
            ],
            stdout=subprocess.DEVNULL,
            stderr=log,
            env={**os.environ, "CARGO_TARGET_DIR": str(TARGET)},
        )
        while metadata.poll() is None:
            pump()
        log.seek(0)
        assert metadata.returncode == 0, log.read().decode(errors="replace")
    identities = []
    for lock in (root_lock, package / "Cargo.lock"):
        with lock.open("rb") as stream:
            packages = tomllib.load(stream)["package"]
        identities.append(
            {
                (p["name"], p["version"], p.get("source"), p.get("checksum"))
                for p in packages
            }
        )
    added = identities[1] - identities[0]
    assert added == {(name, "0.1.0", None, None)}, (
        "fixture dependency identity differs from root lock",
        added,
    )


def digest():
    """固定宿主的完整文件摘要；晚编译模块不得改变宿主二进制。"""
    return hashlib.sha256(BINARY.read_bytes()).hexdigest()


def main():
    """在临时项目运行真实PTY，最终杀进程组并回收本测试的模块产物。"""
    before = digest()
    with (
        tempfile.TemporaryDirectory(prefix="magumu-component-app-") as temporary,
        scripted_model(temporary) as configuration,
    ):
        directory = Path(temporary)
        journal = directory / "journal.jsonl"
        master, slave = pty.openpty()
        original = termios.tcgetattr(slave)
        fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 35, 120, 0, 0))
        screen = pyte.Screen(120, 35)
        stream = pyte.ByteStream(screen)
        output = bytearray()

        def child():
            os.setsid()
            fcntl.ioctl(0, termios.TIOCSCTTY, 0)

        process = subprocess.Popen(
            [
                str(BINARY),
                "--config",
                str(configuration),
                "--workspace",
                temporary,
                "--journal",
                str(journal),
                "--trust-project",
                "--log-dir",
                str(directory / "logs"),
            ],
            stdin=slave,
            stdout=slave,
            stderr=slave,
            preexec_fn=child,
            env={
                **os.environ,
                "TERM": "xterm-256color",
                "HOME": str(directory / "home"),
                "XDG_CONFIG_HOME": str(directory / "global"),
                "XDG_STATE_HOME": str(directory / "state"),
                "XDG_CACHE_HOME": str(directory / "cache"),
            },
        )

        def pump(timeout=0.04):
            """有界读取真实输出并喂入VT模型，不把历史字节当当前画面。"""
            if select.select([master], [], [], timeout)[0]:
                try:
                    data = os.read(master, 65536)
                    output.extend(data)
                    stream.feed(data)
                except OSError:
                    pass

        def visible():
            # pyte.display假定宽字stub永远跟在宽字后；增量覆盖边界时孤立stub仍是空cell
            # 直接投影同一VT buffer，保留所有实际字符并避免char[0]越界
            return "\n".join(
                "".join(screen.buffer[y][x].data for x in range(screen.columns))
                for y in range(screen.lines)
            )

        def until(check, label, timeout=12):
            """持续收取PTY直到可观测条件成立，退出/超时携带画面证据。"""
            deadline = time.monotonic() + timeout
            while time.monotonic() < deadline:
                pump()
                if check():
                    return
                if process.poll() is not None:
                    raise AssertionError(
                        (label, process.returncode, visible(), output[-2000:])
                    )
            # 状态栏按列裁剪；失败时扩宽后读取同一VT，保留完整错误类型供定位。
            before_resize = visible()
            fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack("HHHH", 35, 1200, 0, 0))
            screen.resize(lines=35, columns=1200)
            os.kill(process.pid, signal.SIGWINCH)
            deadline = time.monotonic() + 0.5
            while time.monotonic() < deadline:
                pump()
            raise AssertionError(
                (
                    label,
                    before_resize,
                    "\n".join(line.rstrip() for line in visible().splitlines()[:3]),
                    output[-2000:],
                )
            )

        def send(text):
            os.write(master, text.encode())

        def snapshots():
            """从最后一条可解析Journal记录读取状态，允许末条尚未写完。"""
            if not journal.exists():
                return {}
            for line in reversed(journal.read_bytes().splitlines()):
                try:
                    return json.loads(line)
                except (json.JSONDecodeError, UnicodeDecodeError):
                    pass
            return {}

        def loaded_count():
            """确认本次加载的新回执，避免相同通知文字复用旧画面。"""
            path = directory / "logs/diagnostic.jsonl"
            if not path.exists():
                return 0
            count = 0
            for line in path.read_bytes().splitlines():
                try:
                    fields = json.loads(line).get("fields", {})
                except (json.JSONDecodeError, UnicodeDecodeError):
                    continue
                count += fields.get("event") == "component_loaded"
            return count

        def command(text, marker):
            confirmation = loaded_count()
            loads = text.startswith(("/component load ", "/component reload "))
            loads = loads and "已加载" in marker
            send(text + "\r")
            if (
                marker.startswith('Configuration("')
                or marker == "UnknownBackend"
            ):
                send("/messages \r")
                until(
                    lambda: "MESSAGES" in visible(),
                    "configuration error history",
                )
                send("\x1b[6~" * 24)
                until(
                    lambda: "".join(marker.split())
                    in "".join(visible().split()),
                    "configuration schema failure and explicit error type",
                )
                send("\x17c\x17i")
                until(
                    lambda: "MESSAGES" not in visible(),
                    "close configuration history",
                )
                return
            # VT宽字符续列可省略空格stub；仍核对完整命令回执的所有实字符。
            until(
                lambda: (not loads or loaded_count() > confirmation)
                and "".join(marker.split()) in "".join(visible().split()),
                text,
            )

        fixture = (PACKAGES_ROOT / "app/tests/fixtures/component_module.rs").read_text()
        suffix = ".dylib" if os.uname().sysname == "Darwin" else ".so"

        def build(kind, version):
            """宿主运行中编译单个未知模块，复用共享依赖并核对宿主摘要。"""
            package = directory / ("module_" + kind)
            package.mkdir(exist_ok=True)
            (package / "Cargo.toml").write_text(
                "[package]\n"
                f'name="app_late_{kind}"\n'
                'version="0.1.0"\n'
                'edition="2024"\n'
                "[lib]\n"
                'crate-type=["cdylib"]\n'
                'path="lib.rs"\n'
                "[dependencies]\n"
                "composition_compat={path="
                + json.dumps(str(PACKAGES_ROOT / "compat"))
                + "}\n"
                "composition_native={path="
                + json.dumps(str(PACKAGES_ROOT / "compat-native"))
                + "}\n"
                "[profile.dev]\n"
                "debug=0\n"
                "incremental=false\n"
            )
            source = (
                (
                    (PACKAGES_ROOT / "app/tests/fixtures/adapter_module.rs").read_text()
                    if kind == "adapter"
                    else fixture
                )
                .replace(
                    'std::env::var("FIXTURE_KIND").unwrap_or_default() == "model"',
                    "true" if kind == "model" else "false",
                )
                # 场景点击及Buffer局部按键均绑定窗口，名称沿用动作说明。
                .replace(
                    '        description: "原生局部动作".into(),',
                    '        name: "原生局部动作".into(),\n'
                    '        scope: "window".into(),\n'
                    '        description: "原生局部动作".into(),',
                )
                .replace("NATIVE_MODEL_VERSION", "NativeModel" + version)
                .replace("NATIVE_PANEL_VERSION", "NativePanel" + version)
                .replace("NATIVE_COMMAND_VERSION", "NativeCommand" + version)
                .replace("NATIVE_SCENE_VERSION", "NativeScene" + version)
            )
            if kind == "adapter" and version == "Bad":
                source = source.replace('"type":"number"', '"type":"string"')
            if kind == "tool_display":
                source = (
                    (ROOT / "packages/tui/tests/fixtures/tool_presenter.rs")
                    .read_text()
                    .replace("TOOL_NAME", json.dumps(tool_registration["tool"]))
                    .replace("TOOL_GENERATION", str(tool_registration["generation"]))
                    .replace("NATIVE_DISPLAY_VERSION", "NativeTool" + version)
                )
                tool_type = tool_interface.removeprefix("ui.").removesuffix("/v2")
                source = source.replace(
                    "Shape::Dynamic",
                    'Shape::Object(InterfaceId{namespace:"ui".into(),name:'
                    + json.dumps(tool_type)
                    + ".into(),major:2})",
                )
            with (package / "Cargo.toml").open("a") as manifest:
                manifest.write('\n[dependencies.serde_json]\nversion="1"\n')
                manifest.write(
                    "\n[dependencies.magumu_run_controller]\npath="
                    + json.dumps(str(ROOT / "packages/run-controller"))
                    + "\n"
                )
                manifest.write(
                    "\n[dependencies.magumu_tui]\npath="
                    + json.dumps(str(ROOT / "packages/tui"))
                    + "\n"
                )
                manifest.write(
                    "\n[dependencies.magumu_tool_presenter]\npath="
                    + json.dumps(str(ROOT / "packages/tool-presenter"))
                    + "\n"
                )
            (package / "lib.rs").write_text(source)
            inherit_component_lock(package, "app_late_" + kind, pump)
            # Cargo日志直接写临时文件；等待期间持续驱动终端，避免管道背压。
            with tempfile.TemporaryFile() as log:
                build = subprocess.Popen(
                    [
                        "cargo",
                        "build",
                        "--offline",
                        "--locked",
                        "--manifest-path",
                        str(package / "Cargo.toml"),
                        "--target-dir",
                        str(TARGET),
                    ],
                    stdout=log,
                    stderr=subprocess.STDOUT,
                )
                while build.poll() is None:
                    pump()
                log.seek(0)
                assert build.returncode == 0, log.read().decode(errors="replace")
            assert digest() == before, "module compilation changed fixed app"
            return TARGET / "debug" / ("libapp_late_" + kind + suffix)

        tool_registration = {}
        tool_interface = ""

        def verify_tool_presentation():
            """以真实工具结果固定generation，替换/卸载展示器时禁止重放Run。"""
            nonlocal tool_registration, tool_interface
            send("verify tool presentation\r")
            until(
                lambda: any(
                    tool.get("name") == "fs.list" and tool.get("finished_ms")
                    for tool in snapshots().get("tools", [])
                ),
                "demo tool completed",
            )
            until(
                lambda: all(
                    agent.get("current") is None
                    for agent in snapshots().get("agents", {}).values()
                ),
                "demo Run finished",
            )
            execution = next(
                tool
                for tool in reversed(snapshots()["tools"])
                if tool["name"] == "fs.list"
            )
            tool_registration = {
                "tool": execution["name"],
                "generation": execution["tool_generation"],
            }
            tool_interface = (
                "ui.tool_binding_"
                + execution["name"].encode().hex()
                + "_"
                + str(execution["tool_generation"])
                + "/v2"
            )
            tool_output = execution["output"]
            run_count = len(snapshots()["runs"])
            display = build("tool_display", "One")
            display_manifest = directory / "tool-display.json"
            display_manifest.write_text(
                json.dumps(
                    {
                        "name": "late-tool-view",
                        "backend": "native",
                        "path": str(display),
                        "target": {
                            "kind": "service",
                            "interface": "late.presenter/v1",
                            "ui": True,
                        },
                        "requires": ["ui.tool_presenters/v2", tool_interface],
                        "entry": "activate",
                    }
                )
            )
            command("/component load " + str(display_manifest), "NativeToolOne")
            build("tool_display", "Two")
            command("/component reload late-tool-view", "NativeToolTwo")
            assert snapshots()["tools"][-1]["output"] == tool_output
            assert len(snapshots()["runs"]) == run_count, (
                "display replacement replayed the tool"
            )
            command("/component unload late-tool-view", "组件 late-tool-view 已退役")
            until(
                lambda: "NativeToolTwo" not in visible(),
                "tool display fell back after unload",
            )
            return run_count

        try:
            until(
                lambda: "MAGUMU" in visible(),
                "app started before module build",
            )
            baseline_runs = verify_tool_presentation()
            model = build("model", "One")
            model_manifest = directory / "model.json"
            model_manifest.write_text(
                json.dumps(
                    {
                        "name": "late-model",
                        "backend": "native",
                        "path": str(model),
                        "target": {"kind": "model", "alias": "demo"},
                    }
                )
            )
            command(
                "/component load " + str(model_manifest),
                "组件 late-model 已加载",
            )
            send("/model demo\r")
            until(
                lambda: any(
                    value.get("requested") == "demo"
                    for value in snapshots().get("model_selections", {}).values()
                ) and "demo" in visible(),
                "model selection persisted and visible",
            )
            send("verify native model\r")
            until(
                lambda: any(
                    run.get("text") == "NativeModelOne"
                    for run in snapshots().get("runs", {}).values()
                ),
                "native model used by actual agent",
            )
            until(lambda: "NativeModelOne" in visible(), "native reply visible")
            assert len(snapshots()["runs"]) == baseline_runs + 1
            panel = build("panel", "One")
            panel_manifest = directory / "panel.json"
            panel_manifest.write_text(
                json.dumps(
                    {
                        "name": "late-panel",
                        "backend": "native",
                        "path": str(panel),
                        "target": {
                            "kind": "service",
                            "interface": "late.panel/v1",
                            "ui": True,
                        },
                        "requires": ["ui.desktop/v4", "ui.commands/v3"],
                        "entry": "activate",
                    }
                )
            )
            command("/component load " + str(panel_manifest), "NativePanelOne")
            send("/native-argument na")
            until(
                lambda: "晚编译 · 原生值" in visible(), "late native argument candidate"
            )
            send("\t")
            until(
                lambda: '/native-argument "native value"' in visible(),
                "native completer edited only its argument",
            )
            assert "NativePanelOne" in visible()
            assert "NativeCommandOne" not in visible(), "completion invoked its handler"
            send("\x03")
            command("/native-probe ", "NativeCommandOne")
            # 原生模块在同一路径重新构建，旧映像租约不能被覆盖或被dlopen复用
            build("model", "Two")
            command("/component reload late-model", "组件 late-model 已加载")
            send("verify native replacement\r")
            until(
                lambda: any(
                    run.get("text") == "NativeModelTwo"
                    for run in snapshots().get("runs", {}).values()
                ),
                "recompiled model used without app restart",
            )
            until(
                lambda: "NativeModelTwo" in visible(),
                "new native reply visible",
            )
            build("panel", "Two")
            command("/component reload late-panel", "NativePanelTwo")
            command("/native-probe ", "NativeCommandTwo")
            command("/component unload late-panel", "组件 late-panel 已退役")
            assert "NativeCommandTwo" in visible(), (
                "unload removed retained panel content"
            )
            # 短通知仅作到达信号，消息页显示完整错误和已经退役的命令身份。
            send("/native-probe\r")
            until(
                lambda: 'command:/native-probe' in visible(),
                "unloaded callback rejection notification",
            )
            send("/messages \r")
            until(lambda: "MESSAGES" in visible(), "callback error history")
            send("\x1b[6~" * 24)
            until(
                lambda: 'InvalidArguments("命令不存在或已卸载：/native-probe")'
                in "".join(visible().split()),
                "unloaded callback full error and explicit type",
            )
            send("\x17c")
            until(lambda: "MESSAGES" not in visible(), "close error history")
            assert "NativeCommandTwo" in visible()
            panel = build("panel", "Keys")
            keys_manifest = directory / "native_keys.json"
            keys_manifest.write_text(
                json.dumps(
                    {
                        "name": "late-keys",
                        "backend": "native",
                        "path": str(panel),
                        "target": {
                            "kind": "service",
                            "interface": "late.panel/v1",
                            "ui": True,
                        },
                        "requires": ["ui.desktop/v4", "ui.actions/v3"],
                        "entry": "activate_keys",
                    }
                )
            )
            command("/component load " + str(keys_manifest), "NativePanelKeys")
            until(
                lambda: "组件 late-keys " in visible(),
                "native key contribution committed",
            )
            send("\x1bOQ")
            until(
                lambda: "NativeCommandKeys" in visible(),
                "native Action and buffer-local F2 binding",
            )
            send("\x17i")
            send("/component unload late-keys\r")
            until(
                lambda: (
                    "组件 late-keys " in visible() and "内容提供者离线" in visible()
                ),
                "native Action/keymap retired and retained panel offline",
            )
            assert len(snapshots()["runs"]) == baseline_runs + 2, (
                "panel/command operations created extra runs"
            )
            send("\x1b2")
            until(
                lambda: "TASKS" in visible(),
                "unobscured tasks Tab for Provider management",
            )
            send("\x17i")
            adapter = build("adapter", "AdapterOne")
            adapter_manifest = directory / "adapter.json"
            adapter_manifest.write_text(
                json.dumps(
                    {
                        "name": "late-api",
                        "backend": "native",
                        "path": str(adapter),
                        "target": {
                            "kind": "adapter",
                            "api_type": "late-native",
                        },
                    }
                )
            )
            command(
                "/component load " + str(adapter_manifest),
                "组件 late-api 已加载",
            )
            provider_path = directory / "provider.json"
            provider_path.write_text(
                json.dumps(
                    {
                        "name": "late",
                        "adapter": "late-native",
                        "endpoint": "native://local",
                        "models": [
                            {
                                "name": "fast",
                                "model": "remote-new",
                                "context_length": 32000,
                                "max_output_tokens": 2048,
                                "output_limit": 1024,
                                "parameters": {"temperature": 0.5},
                            }
                        ],
                    }
                )
            )
            command("/provider load " + str(provider_path), "Provider late 已加载")
            send("/model late/fast\r")
            until(
                lambda: (
                    next(iter(snapshots().get("agents", {}).values()), {}).get("model")
                    == "late/fast"
                ),
                "new Adapter Provider model selected",
            )
            send("verify unknown api type\r")
            until(
                lambda: any(
                    run.get("text") == "NativeModelAdapterOne:remote-new"
                    for run in snapshots().get("runs", {}).values()
                ),
                "unknown API type used by real agent",
            )
            build("adapter", "AdapterTwo")
            command("/component reload late-api", "组件 late-api 已加载")
            send("verify api replacement\r")
            until(
                lambda: any(
                    run.get("text") == "NativeModelAdapterTwo:remote-new"
                    for run in snapshots().get("runs", {}).values()
                ),
                "replaced Adapter used without host rebuild",
            )
            assert len(snapshots()["runs"]) == baseline_runs + 4, (
                "Adapter replacement replayed a Run"
            )
            build("adapter", "Bad")
            command(
                "/component reload late-api",
                'Configuration("模型选项或参数Schema校验失败")',
            )
            send("verify failed adapter rollback\r")
            until(
                lambda: (
                    sum(
                        run.get("text") == "NativeModelAdapterTwo:remote-new"
                        for run in snapshots().get("runs", {}).values()
                    )
                    == 2
                ),
                "failed Adapter replacement restored previous implementation",
            )
            assert len(snapshots()["runs"]) == baseline_runs + 5, (
                "failed replacement replayed work"
            )
            command("/component unload late-api", "组件 late-api 已退役")
            # 固定宿主不链接Lua；启动后才构建并载入语言支持组件
            runtime_build = subprocess.run(
                ["cargo", "build", "-p", "composition_language_lua"],
                cwd=ROOT,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            assert runtime_build.returncode == 0, runtime_build.stderr
            runtime = TARGET / "debug/libcomposition_language_lua.so"
            runtime_manifest = directory / "runtime.json"
            runtime_manifest.write_text(
                json.dumps(
                    {
                        "name": "lua-runtime",
                        "backend": "native",
                        "path": str(runtime),
                        "target": {
                            "kind": "backend",
                            "language": "lua",
                            "version": 2,
                        },
                    }
                )
            )
            script = directory / "language_model.lua"

            def language_source(label):
                script.write_text(
                    """return function(ctx)
                    local count = 0
                    return ctx:object(ctx:describe('agent.model_64656d6f/v6'), {
                        tokens = function() return ctx:integer('1024', false) end,
                        generate = function(args)
                            count = count + 1
                            local reply = args[2]:push(ctx:variant('agent.model_event/v3', 'Text', {
                                text = 'LANGUAGE_MODEL_"""
                    + label
                    + """:' .. count
                            }))
                            if reply.case ~= 'ok' then return reply end
                            return args[2]:push(ctx:variant('agent.model_event/v3', 'Finished', {}))
                        end,
                    })
                end"""
                )

            language_source("A")
            script_manifest = directory / "language_model.json"
            script_manifest.write_text(
                json.dumps(
                    {
                        "name": "lua-model",
                        "backend": "lua",
                        "path": str(script),
                        "target": {"kind": "model", "alias": "demo"},
                    }
                )
            )
            command("/component unload late-model", "组件 late-model 已退役")
            command("/component load " + str(script_manifest), "UnknownBackend")
            command(
                "/component load " + str(runtime_manifest),
                "组件 lua-runtime 已加载",
            )
            command(
                "/component load " + str(script_manifest),
                "组件 lua-model 已加载",
            )
            command("/component list ", "受管组件")
            until(
                lambda: "活跃实例 " in visible() and "批次 " in visible(),
                "typed manager inventory displayed as human text",
            )
            assert len(snapshots()["runs"]) == baseline_runs + 5, (
                "listing replayed work"
            )
            # 清单使用可滚动浮窗，关闭后回到输入，不让后续命令被只读窗口吞掉。
            send("\x17c\x17i")
            send("/model demo\r")
            until(
                lambda: (
                    next(iter(snapshots().get("agents", {}).values()), {}).get("model")
                    == "demo"
                ),
                "language model selected",
            )

            def language_run(expected, count):
                send("verify runtime lifecycle\r")
                until(
                    lambda: any(
                        run.get("text") == expected
                        for run in snapshots().get("runs", {}).values()
                    ),
                    expected,
                )
                assert len(snapshots()["runs"]) == baseline_runs + count, (
                    "language runtime transition replayed a Run"
                )

            language_run("LANGUAGE_MODEL_A:1", 6)
            command("/component reload lua-runtime", "组件 lua-runtime 已加载")
            language_run("LANGUAGE_MODEL_A:2", 7)
            command("/component unload lua-runtime", "组件 lua-runtime 已退役")
            command("/component list ", "lua-runtime | 活跃实例 ")
            assert "保留旧版本实例" in visible(), (
                "active Lua factory must retain runtime code"
            )
            send("\x17c\x17i")
            language_run("LANGUAGE_MODEL_A:3", 8)
            command("/component reload lua-model", "UnknownBackend")
            language_run("LANGUAGE_MODEL_A:4", 9)
            command(
                "/component load " + str(runtime_manifest),
                "组件 lua-runtime 已加载",
            )
            language_source("B")
            command("/component reload lua-model", "组件 lua-model 已加载")
            language_run("LANGUAGE_MODEL_B:1", 10)
            # 颜色断言固定明确主题，独立于应用默认主题选择。
            command("/theme select frappe ", "主题 frappe")
            native_scene = build("scene", "One")
            native_manifest = directory / "scene-native.json"
            native_manifest.write_text(
                json.dumps(
                    {
                        "name": "late-scene",
                        "backend": "native",
                        "path": str(native_scene),
                        "target": {
                            "kind": "service",
                            "interface": "late.panel/v1",
                            "ui": True,
                        },
                        "requires": [
                            "ui.desktop/v4",
                            "ui.actions/v3",
                            "ui.highlights/v2",
                        ],
                        "entry": "activate_scene",
                    }
                )
            )
            command("/component load " + str(native_manifest), "NativeSceneOne")
            until(
                lambda: any(
                    cell.data == "N" and cell.fg == "babbf1"
                    for row in screen.buffer.values()
                    for cell in row.values()
                ),
                "native scene uses Frappe title group",
            )
            point = next(
                (x, y)
                for y, row in screen.buffer.items()
                for x, cell in row.items()
                if cell.data == "N"
                and "".join(row[x + i].data for i in range(14)) == "NativeSceneOne"
            )
            send(
                f"\x1b[<0;{point[0] + 1};{point[1] + 1}M\x1b[<0;{point[0] + 1};{point[1] + 1}m"
            )
            until(
                lambda: "NativeNodeClicked" in visible(),
                "unknown native node action",
            )
            send("\x17i")
            command("/component unload late-scene", "组件 late-scene 已退役")
            command(
                "/component load " + str(PACKAGES_ROOT / "app/components/scene.json"),
                "组件 example-scene 已加载",
            )
            until(lambda: "组件定义结构" in visible(), "unknown retained layout")
            send("\x17i")
            command(
                "/component load " + str(PACKAGES_ROOT / "app/components/theme.json"),
                "组件 example-theme 已加载",
            )
            command("/theme select example-theme ", "主题 example-theme")
            until(
                lambda: any(
                    cell.data == "组" and cell.fg == "76d7b4"
                    for row in screen.buffer.values()
                    for cell in row.values()
                ),
                "independent theme colours the scene without rewriting it",
            )
            point = next(
                (x, y)
                for y, row in screen.buffer.items()
                for x, cell in row.items()
                if cell.data == "组" and cell.fg == "76d7b4"
            )
            send(
                f"\x1b[<0;{point[0] + 1};{point[1] + 1}M\x1b[<0;{point[0] + 1};{point[1] + 1}m"
            )
            until(
                lambda: "已点击原节点 #4" in visible(),
                "retained node click uses ActionRegistry and original node identity",
            )
            send("\x17i")
            assert len(snapshots()["runs"]) == baseline_runs + 10, (
                "theme/scene caused a model Run"
            )
            command("/component unload example-scene", "组件 example-scene 已退役")
            command("/component unload example-theme", "组件 example-theme 已退役")
            command("/component unload lua-model", "组件 lua-model 已退役")
            # 内容切换保留所有窗口布局；展开终端使多次分割后的默认窗口可读。
            fcntl.ioctl(
                slave,
                termios.TIOCSWINSZ,
                struct.pack("HHHH", screen.lines, 1200, 0, 0),
            )
            screen.resize(lines=screen.lines, columns=1200)
            os.kill(process.pid, signal.SIGWINCH)
            send("\x1b3")
            until(lambda: "INBOX" in visible(), "无扩展覆盖的收件箱Tab")
            send("\x17i")
            command("/component unload lua-runtime", "组件 lua-runtime 已退役")
            assert digest() == before
            send("\x04")
            deadline = time.monotonic() + 12
            while process.poll() is None and time.monotonic() < deadline:
                pump()
            assert process.poll() == 0, (process.poll(), visible())
            assert termios.tcgetattr(slave) == original, "terminal flags not restored"
            assert b"\x1b[?1049l" in output
            print(
                "PTY PASS: fixed non-Lua app -> late tools/model/Adapter/runtime"
                " -> unknown retained scene and independent theme"
                " -> lifecycle replacement/offline -> safe unload; host hash unchanged"
            )
        finally:
            if process.poll() is None:
                os.killpg(process.pid, signal.SIGKILL)
                process.wait()
            os.close(master)
            os.close(slave)
            # 固定宿主和所有模块进程退出后，只回收本测试的包产物，保留共享依赖。
            target = TARGET / "debug"
            for kind in ("model", "panel", "scene", "adapter", "tool_display"):
                package = "app_late_" + kind
                for artifact in target.glob("lib" + package + ".*"):
                    artifact.unlink(missing_ok=True)
                for artifact in (target / "deps").glob("*" + package + "*"):
                    if artifact.is_file():
                        artifact.unlink(missing_ok=True)
                for fingerprint in (target / ".fingerprint").glob(package + "-*"):
                    shutil.rmtree(fingerprint)


if __name__ == "__main__":
    main()
