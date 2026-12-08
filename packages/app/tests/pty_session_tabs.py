#!/usr/bin/env python3
"""2026 会话切换真实 PTY 回归；MAGUMU_BIN 指向完整装配的宿主。"""

import argparse
import json
import os
from pathlib import Path
import re
import secrets
import tempfile
import time
from unittest.mock import patch


LABEL = re.compile(r"[●○]\s+([^●○\n]+)")
SESSION = re.compile(r"(?:会话|Conversation)\s+(\d+)")
EDITOR = re.compile(r"(?:输入|Input)\s+(\d+)")


def arguments():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rounds", type=int, default=12, help="完整往返轮数，默认 12")
    parser.add_argument(
        "--timeout", type=float, default=180, help="整轮截止秒数，默认 180"
    )
    parser.add_argument(
        "--check-contract",
        action="store_true",
        help="只核对依赖与源码键位，等待宿主装配时使用",
    )
    args = parser.parse_args()
    if args.rounds < 1 or args.timeout <= 0:
        parser.error("rounds 与 timeout 须为正数")
    return args


def check_contract(root):
    defaults = (root / "packages/tui/src/keymap/defaults.rs").read_text()
    for declaration in (
        '("i", "ui.focus_editor")',
        '("w", "ui.window.next")',
        '("t", "ui.tab.new")',
        '("p", "ui.tab.previous")',
        '("n", "ui.tab.next")',
        '("Alt+1", "ui.view.agents")',
    ):
        assert declaration in defaults, f"默认键位已改变：{declaration}"
    keys = (root / "packages/tui/src/keys.rs").read_text()
    assert "KeyCode::Char('/') => \"sidebar.search\"" in keys
    assert '"sidebar.exit"' in keys
    print("PASS: pyte / PTY helper imports / source keymap contract", flush=True)


def labels(visible):
    return [
        match.group(1).strip(" │┃┆")
        for line in visible.splitlines()
        for match in LABEL.finditer(line)
    ]


def assert_tabs(visible, agent):
    titles = labels(visible)
    sessions = [
        match.group(1) for title in titles if (match := SESSION.fullmatch(title))
    ]
    assert sessions == [str(agent)], f"会话标签累积或目标错误：{titles!r}"
    for shared in ("Tasks", "Inbox", "Runtime"):
        assert titles.count(shared) == 1, f"共享标签改变：{titles!r}"
    editors = [title for title in titles if EDITOR.fullmatch(title)]
    assert len(editors) <= 1, f"输入标签累积：{titles!r}"
    assert "候选 0" not in visible and "会话 0" not in visible
    return titles


def isolated_environment():
    # 继承 PATH/动态加载设置；外部配置、Pi 目录和凭据来源使用隔离值。
    return {
        key: value
        for key, value in os.environ.items()
        if not key.startswith(("MAGUMU_", "PI_", "OPENAI_", "ANTHROPIC_"))
    }


def capture(terminal, evidence, name):
    visible = terminal.visible()
    (evidence / f"{name}.screen.txt").write_text(visible)
    title_lines = [
        line for line in visible.splitlines() if "● " in line or "○ " in line
    ]
    (evidence / f"{name}.titles.txt").write_text("\n".join(title_lines))
    return visible


def settle(terminal):
    deadline = min(terminal.deadline, time.monotonic() + 0.3)
    while time.monotonic() < deadline:
        terminal.pump()
    assert terminal.process.poll() is None, "宿主提前退出"


def focus_sidebar(terminal):
    # Ui::click 只在命中实际 Agent 条目时聚焦目录；标题点击保持原焦点。
    terminal.send("\x1b")
    settle(terminal)
    for y, line in enumerate(terminal.visible().splitlines(), start=1):
        sidebar = line.split("│", 1)[0]
        if not re.match(r"^\s*[▸›]?\s*\d+\s+\S", sidebar):
            continue
        x = 4
        terminal.send(f"\x1b[<0;{x};{y}M\x1b[<0;{x};{y}m")
        settle(terminal)
        terminal.send("/")
        terminal.wait(lambda: "搜索：" in terminal.visible(), "聚焦侧栏搜索")
        return
    raise AssertionError("真实画面中缺少可聚焦的 Agent 条目")


def select_agent(terminal, name, agent):
    focus_sidebar(terminal)
    terminal.send(name)
    terminal.wait(lambda: f"搜索：{name}" in terminal.visible(), f"侧栏筛选 {name}")
    terminal.send("\r")
    terminal.wait(
        lambda: re.search(
            rf"[●○]\s+(?:会话|Conversation)\s+{agent}(?:\s|$)", terminal.visible()
        ),
        f"侧栏绑定会话 {agent}",
    )
    settle(terminal)


def edit_agent(terminal, name):
    terminal.send("\x17i")
    terminal.wait(lambda: f"{name} · " in terminal.visible(), f"聚焦 {name} 草稿")
    settle(terminal)


def create_agents(terminal, prefix):
    agents = []
    for index in range(3):
        name = f"{prefix}-{index}"
        terminal.input(default=True)
        terminal.command(f"/agent {name} implementer local/demo")
        terminal.wait(
            lambda: any(
                item["name"] == name
                for item in terminal.state().get("agents", {}).values()
            ),
            f"真实 /agent 创建 {name}",
        )
        agent = next(
            item for item in terminal.state()["agents"].values() if item["name"] == name
        )
        agents.append((name, agent["id"]))
    return agents


def exercise(terminal, evidence, rounds):
    agents = create_agents(terminal, "tabs-" + secrets.token_hex(3))
    drafts = {name: "draft-" + secrets.token_hex(6) for name, _ in agents}
    for name, agent in agents:
        select_agent(terminal, name, agent)
        edit_agent(terminal, name)
        terminal.send(drafts[name])
        terminal.wait(lambda: drafts[name] in terminal.visible(), "草稿留存")
        capture(terminal, evidence, f"draft-created-{name}")
    # 显式新增 Workspace Tab，继承的窗口引用也应保持一致。
    terminal.send("\x1b")
    settle(terminal)
    terminal.send("\x17t")
    settle(terminal)
    terminal.send("\x17p")
    settle(terminal)
    for iteration in range(rounds):
        for visit, (name, agent) in enumerate(agents + list(reversed(agents))):
            select_agent(terminal, name, agent)
            edit_agent(terminal, name)
            terminal.wait(
                lambda: drafts[name] in terminal.visible(),
                f"第 {iteration + 1} 轮草稿恢复 {name}",
            )
            visible = capture(terminal, evidence,
                              f"round-{iteration + 1}-visit-{visit}-{name}")
            assert_tabs(visible, agent)
            for other, draft in drafts.items():
                if other != name:
                    assert draft not in visible, f"草稿串到 {name}：{other}"
        print(
            f"PASS: 往返 {iteration + 1}/{rounds}，会话标签 1，共享标签 3", flush=True
        )
    terminal.send("\x1b")
    settle(terminal)
    terminal.send("\x17n")
    settle(terminal)
    name, agent = agents[0]
    select_agent(terminal, name, agent)
    edit_agent(terminal, name)
    assert drafts[name] in terminal.visible(), "显式 Tab 的共享草稿改变"
    assert_tabs(capture(terminal, evidence, "explicit-tab"), agent)
    state = terminal.state()
    assert not state.get("runs"), "草稿切换意外提交了模型 Run"
    (evidence / "agents.txt").write_text(json.dumps(agents))


def main():
    args = arguments()
    import pty_collaboration as helper
    from model_fixture import scripted_model

    check_contract(helper.ROOT)
    if args.check_contract:
        return
    assert helper.BINARY.is_file(), f"缺少完整装配 bin：{helper.BINARY}"
    assert os.access(helper.BINARY, os.X_OK), f"bin 无执行权限：{helper.BINARY}"
    evidence = Path(tempfile.mkdtemp(prefix="magumu-session-tabs-", dir="/tmp"))
    print(f"证据：{evidence}；宿主：{helper.BINARY}", flush=True)
    with tempfile.TemporaryDirectory(
        prefix="magumu-tabs-home-", dir="/tmp"
    ) as directory:
        requests = []
        terminal = None
        try:
            with scripted_model(directory, observations=requests) as configuration:
                with patch.dict(os.environ, isolated_environment(), clear=True):
                    terminal = helper.Terminal(
                        directory, configuration, time.monotonic() + args.timeout
                    )
                terminal.ready()
                exercise(terminal, evidence, args.rounds)
                terminal.finish()
                assert not requests, f"预期零模型 HTTP 请求，实际 {len(requests)}"
        finally:
            if terminal is not None:
                capture(terminal, evidence, "final")
                (evidence / "terminal.pty").write_bytes(terminal.output)
                terminal.cleanup()
    print(
        f"PASS: 真实 PTY / 草稿恢复 / 标签稳定 / 显式 Tab / 零模型请求 / 终端恢复；{evidence}"
    )


if __name__ == "__main__":
    main()
