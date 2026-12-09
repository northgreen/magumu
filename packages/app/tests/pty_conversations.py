#!/usr/bin/env python3
"""2026 会话/Agents 搜索与群浮窗真实 PTY 回归。

只启动 --bin 指定的独立装配。--contract 接收 writer 确认的交互 JSON：
keys: sidebar, conversations, agents（字符串用 JSON 的 \\u001b 表示 Esc）；
labels: conversations, agents, search, group_form, agent_item, group_item；
selected_pattern: 带命名组 name 的整行正则，提取当前选中名称；
modal_background: pyte 背景颜色，如 181818；
sidebar_rect: 160x60 终端的 [x, y, width, height]，仅框住侧栏内容。
例：selected_pattern 为 "^.*› (?P<name>.*)$" 时须按实际行格式收窄。
该合同尚未确认时只运行 --help / Python 语法检查。
"""

import argparse
import json
import os
from pathlib import Path
import re
import secrets
import tempfile
import time

import pty_collaboration as collaboration
from model_fixture import scripted_model


def cells(terminal):
    return {
        (x, y): terminal.screen.buffer[y][x]
        for y in range(terminal.screen.lines)
        for x in range(terminal.screen.columns)
    }


def checkpoint(terminal, name):
    destination = terminal.directory / (name + ".txt")
    destination.write_text(terminal.visible())
    (terminal.directory / (name + "-cells.json")).write_text(
        json.dumps(
            [
                {
                    "x": x,
                    "y": y,
                    "text": cell.data,
                    "fg": cell.fg,
                    "bg": cell.bg,
                    "reverse": cell.reverse,
                    "bold": cell.bold,
                }
                for (x, y), cell in cells(terminal).items()
            ],
            ensure_ascii=False,
        )
    )
    print(f"画面：{destination}", flush=True)


def sidebar(terminal, contract):
    x, y, width, height = contract["sidebar_rect"]
    return "\n".join(
        "".join(terminal.screen.buffer[row][column].data
                for column in range(x, x + width))
        for row in range(y, y + height)
    )


def selected(terminal, contract):
    matches = [
        match.group("name").strip()
        for line in sidebar(terminal, contract).splitlines()
        if (match := re.search(contract["selected_pattern"], line))
    ]
    assert len(matches) == 1, f"选中行应唯一：{matches}"
    return matches[0]


def show_sidebar(terminal, contract, tab):
    # 群结果打开独立 desktop Tab；先切回原 Tab，再检查原侧栏身份。
    if "┌群 #" in terminal.visible() and "会话列表" not in terminal.visible():
        terminal.send("\x17p")
        terminal.wait(lambda: "会话列表" in terminal.visible(), "从群 Tab 返回原 Tab")
    terminal.input(default=True)
    terminal.send(contract["keys"]["sidebar"])
    terminal.wait(lambda: "会话列表" in sidebar(terminal, contract), "聚焦侧栏")
    if contract["labels"][tab] not in sidebar(terminal, contract):
        terminal.send(contract["keys"][tab])
    terminal.wait(
        lambda: contract["labels"][tab] in terminal.visible(), f"{tab} 页签可见"
    )


def assert_overlay(terminal, baseline, contract):
    current = cells(terminal)
    background = contract["modal_background"]
    candidates = {
        (x, y)
        for (x, y), cell in current.items()
        if cell.bg in (background, contract["input_background"])
    }
    components = []
    while candidates:
        pending = [candidates.pop()]
        component = set(pending)
        while pending:
            x, y = pending.pop()
            for neighbor in ((x-1, y), (x+1, y), (x, y-1), (x, y+1)):
                if neighbor in candidates:
                    candidates.remove(neighbor)
                    component.add(neighbor)
                    pending.append(neighbor)
        components.append(component)
    fill = max(components, key=len)
    assert len(fill) >= 100, f"深色浮窗背景面积不足：{len(fill)}"
    left, right = min(x for x, _ in fill), max(x for x, _ in fill)
    top, bottom = min(y for _, y in fill), max(y for _, y in fill)
    assert 0 < left < right < terminal.screen.columns - 1, (left, right)
    assert 0 < top < bottom < terminal.screen.lines - 1, (top, bottom)
    # dim 可以改色；比较字符和坐标，保留四周几何与可读原场景。
    regions = [
        lambda x, y: x < left,
        lambda x, y: x > right,
        lambda x, y: y < top,
        lambda x, y: y > bottom,
    ]
    for index, region in enumerate(regions):
        same = [
            pos for pos, old in baseline.items()
            if region(*pos) and current[pos].data == old.data
        ]
        assert len(same) >= 10, f"浮窗第 {index} 侧原 scene 被覆盖"
    preserved = [
        pos
        for pos, old in baseline.items()
        if old.data.strip()
        and current[pos].data == old.data
        and not (left <= pos[0] <= right and top <= pos[1] <= bottom)
    ]
    assert len(preserved) >= 10, "浮窗四周原 scene 的文字消失"
    assert len(components) == 1, f"表单应只有一个连续浮窗：{len(components)}"
    for (x, y), cell in current.items():
        if (left <= x <= right and top <= y <= bottom
                and (x < left + 2 or x > right - 2 or y == top or y == bottom)):
            assert not cell.data.strip(), f"浮窗 2x1 padding 被文字占用：{x},{y}={cell.data}"
    headings = [(x, y) for (x, y), cell in current.items()
                if cell.data == "名" and "".join(
                    current[(column, y)].data for column in range(x, right + 1)
                ).startswith("名称 · 1/5")]
    assert headings == [(left + 2, top + 1)], f"表单 padding/header 错位：{headings}"


def search_round(terminal, contract, query, expected, hidden, exit_key, label, tab="conversations"):
    show_sidebar(terminal, contract, tab)
    search_label = contract["labels"]["search"]
    assert search_label not in terminal.visible(), "搜索框应临时出现"
    terminal.send("/")
    terminal.wait(lambda: search_label in terminal.visible(), "临时搜索框出现")
    # 按 Unicode 字符逐个输入，最终命中必须发生在 Enter 之前。
    for index, character in enumerate(query):
        terminal.send(character)
        terminal.wait(
            lambda: query[:index + 1] in sidebar(terminal, contract),
            f"搜索输入 {character}",
        )
    terminal.wait(
        lambda: expected in sidebar(terminal, contract) and hidden not in sidebar(terminal, contract),
        label + " 中文关键词实时过滤",
    )
    terminal.send("\x1b[B")
    terminal.wait(lambda: any(re.search(contract["selected_pattern"], line)
                             and expected in line
                             for line in sidebar(terminal, contract).splitlines()),
                  label + " 箭头选中结果完整帧")
    before = selected(terminal, contract)
    assert expected in before, (expected, before)
    checkpoint(terminal, label + "-query")
    terminal.send(exit_key)
    terminal.wait(lambda: search_label not in terminal.visible()
                  and expected in terminal.visible(), label + " 搜索框消失并打开选中身份")
    checkpoint(terminal, label + "-opened")
    show_sidebar(terminal, contract, tab)
    terminal.wait(lambda: any(re.search(contract["selected_pattern"], line)
                             and expected in line for line in sidebar(terminal, contract).splitlines()),
                  label + " 重新展示侧栏原选中身份")
    assert selected(terminal, contract) == before, "退出搜索后选中项跳转"
    checkpoint(terminal, label + "-exit")


def exercise(terminal, contract, observations):
    terminal.ready()
    suffix = secrets.token_hex(3)
    agent_name, group_name = "协作者-" + suffix, "讨论群-" + suffix
    terminal.command(f"/agent {agent_name} reviewer")
    terminal.wait(
        lambda: any(
            agent["name"] == agent_name for agent in terminal.state()["agents"].values()
        ),
        "Agent Journal 持久确认",
    )
    show_sidebar(terminal, contract, "conversations")
    terminal.input(default=True)
    terminal.pump(0.15)
    baseline = cells(terminal)
    terminal.command("/group create")
    terminal.wait(
        lambda: contract["labels"]["group_form"] in terminal.visible(), "群创建浮窗"
    )
    assert_overlay(terminal, baseline, contract)
    checkpoint(terminal, "modal")
    terminal.send("\x1b")
    terminal.wait(lambda: contract["labels"]["group_form"] not in terminal.visible()
                  and "[group_form]" not in terminal.visible(), "Esc 关闭浮窗返回原场景")
    checkpoint(terminal, "modal-esc")
    # 直接发送命令，验证 Esc 恢复原 composer 焦点，无额外聚焦动作。
    terminal.command("/group create")
    terminal.wait(lambda: contract["labels"]["group_form"] in terminal.visible(),
                  "原焦点再次打开群表单")
    terminal.edit_group_name(group_name)
    terminal.send("\t \t\x1b[B \r")
    terminal.wait(
        lambda: len(terminal.state().get("collaboration", {}).get("groups", [])) == 1,
        "群创建 Journal 持久确认",
    )
    saved_group = collaboration.group(terminal.state())
    assert saved_group["name"] == group_name, saved_group
    show_sidebar(terminal, contract, "conversations")
    terminal.wait(
        lambda: all(
            text in sidebar(terminal, contract)
            for text in (
                agent_name,
                group_name,
                contract["labels"]["agent_item"],
                contract["labels"]["group_item"],
            )
        ),
        "会话页签同时展示 Agent 与 Group 身份",
    )
    checkpoint(terminal, "conversations")
    search_round(
        terminal, contract, "讨论群", group_name, agent_name, "\x1b", "group-esc"
    )
    search_round(
        terminal, contract, "协作者", agent_name, group_name, "\r", "agent-enter"
    )
    show_sidebar(terminal, contract, "agents")
    terminal.wait(
        lambda: (
            agent_name in sidebar(terminal, contract) and group_name not in sidebar(terminal, contract)
        ),
        "Agents 保留 Agent 管理列表",
    )
    checkpoint(terminal, "agents")
    search_round(
        terminal, contract, "协作者", agent_name, group_name, "\x1b", "agents-esc", tab="agents"
    )
    terminal.finish()
    persisted = collaboration.snapshot(terminal.journal)
    assert collaboration.group(persisted) == saved_group, "退出后群身份变化"
    assert any(agent["name"] == agent_name for agent in persisted["agents"].values())
    assert not observations, "纯 UI 验证产生了模型请求"
    print(
        "PASS：浮窗深色背景/四周原scene、双身份/页签、中文实时搜索、选中保持、Journal群身份、终端还原"
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--bin", required=True, type=Path, help="本轮 writer 的独立装配 magumu 路径"
    )
    parser.add_argument(
        "--contract", required=True, type=Path, help="writer 确认的准确键位与标签 JSON"
    )
    parser.add_argument(
        "--artifacts",
        required=True,
        type=Path,
        help="临时目录内、当前尚未存在的证据目录",
    )
    parser.add_argument("--timeout", type=float, default=100)
    args = parser.parse_args()
    binary = args.bin.resolve(strict=True)
    assert os.access(binary, os.X_OK), binary
    assert "target" not in binary.parts, "请提供 target 外完整独立装配"
    contract = json.loads(args.contract.read_text())
    for key in ("sidebar", "conversations", "agents"):
        assert contract["keys"][key], key
    for key in (
        "conversations",
        "agents",
        "search",
        "group_form",
        "agent_item",
        "group_item",
    ):
        assert contract["labels"][key], key
    x, y, width, height = contract["sidebar_rect"]
    assert 0 <= x < x + width <= 160 and 0 <= y < y + height <= 60
    assert "name" in re.compile(contract["selected_pattern"]).groupindex
    assert contract["modal_background"] not in ("default", ""), "需显式深色颜色值"
    directory = args.artifacts.resolve()
    assert any(directory.is_relative_to(root) for root in
               (Path(tempfile.gettempdir()).resolve(), Path("/tmp"))), (
        "证据与状态须位于 TMPDIR"
    )
    directory.mkdir(parents=True, exist_ok=False)
    collaboration.BINARY = binary
    print(f"PTY binary={binary}，隔离状态/证据={directory}", flush=True)
    observations = []
    with scripted_model(str(directory), observations=observations) as configuration:
        terminal = collaboration.Terminal(
            str(directory), configuration, time.monotonic() + args.timeout
        )
        try:
            exercise(terminal, contract, observations)
        except BaseException:
            checkpoint(terminal, "failure")
            terminal.failure()
            raise
        finally:
            terminal.cleanup()


if __name__ == "__main__":
    main()
