"""真实UI场景；逐尝试记录失败，身份与VT帧约束响应终点。"""

import os
import re
import signal
import time
import uuid


def unique(prefix):
    return prefix + uuid.uuid4().hex[:12]


def active(terminal):
    return [
        a
        for a in terminal.snapshot().get("agents", {}).values()
        if a.get("current") is not None
    ]


def input_event(terminal, sink, scenario, index, prerequisite=lambda: True):
    token = unique("I")

    def operation():
        if not prerequisite():
            raise AssertionError("sampling prerequisite expired")
        terminal.clear_input()
        return {
            "sentinel": token,
            **terminal.measure(
                token.encode(), lambda: token in terminal.visible(), token
            ),
        }

    terminal.attempt(sink, scenario, index, operation)
    return token


def ready(terminal):
    terminal.until(
        lambda: "MAGUMU" in terminal.visible() and "─" in terminal.visible(),
        "initial frame",
        30,
    )
    token = unique("READY")
    result = terminal.measure(
        token.encode(), lambda: token in terminal.visible(), "input ready"
    )
    terminal.clear_input()
    return result


def idle(terminal, fixture, sink, count):
    for index in range(count):
        input_event(terminal, sink, "idle_input", index)


def switch_tabs(terminal, sink, scenario, index):
    terminal.attempt(
        sink,
        scenario,
        index,
        lambda: terminal.measure(
            b"\x1b2", lambda: "TASKS" in terminal.visible(), "tasks buffer"
        ),
    )
    terminal.send("\x1b1\x17i")
    terminal.until(lambda: "TASKS" not in terminal.visible(), "conversation")


def cancel_observation(terminal, run_id, timeout=8):
    """独立采集Journal发布与明确Cancelled卡片；保留真实VT捕获时间。"""
    anchor = f"Run #{run_id} · Cancelled"
    if anchor in terminal.visible():
        raise AssertionError("cancellation anchor already visible")
    start = time.monotonic_ns()
    result = {
        "start_ns": start,
        "deadline_ns": start + int(timeout * 1e9),
        "run_id": run_id,
        "vt_anchor": anchor,
        "journal_end_ns": None,
        "vt_end_ns": None,
    }
    try:
        terminal.send("\x1b")
        while time.monotonic_ns() < result["deadline_ns"]:
            stamp = terminal.pump()
            run = terminal.snapshot().get("runs", {}).get(str(run_id), {})
            if run.get("state") == "Cancelled" and result["journal_end_ns"] is None:
                result["journal_end_ns"] = time.monotonic_ns()
            if stamp is not None and result["vt_end_ns"] is None:
                if anchor in terminal.visible():
                    result["vt_end_ns"] = stamp
            if result["journal_end_ns"] is not None and result["vt_end_ns"] is not None:
                return {
                    **result,
                    "end_ns": result["vt_end_ns"],
                    "latency_ms": (result["vt_end_ns"] - start) / 1e6,
                    "journal_latency_ms": (result["journal_end_ns"] - start) / 1e6,
                }
            if terminal.process.poll() is not None:
                raise ChildProcessError("process_exit:cancel")
        raise TimeoutError("explicit cancellation VT anchor absent")
    except Exception as error:
        error.measurement = result
        raise


def model_wait(terminal, fixture, sink, count):
    for index in range(count):
        token = unique("PERF_wait_")

        def prepare():
            terminal.clear_input()
            terminal.submit(token)
            terminal.until(lambda: fixture.has(token, "request"), "model entered")
            return {}

        terminal.attempt(sink, "model_wait_prepare", index, prepare)
        input_event(
            terminal,
            sink,
            "model_wait_input",
            index,
            lambda: not fixture.has(token, "headers"),
        )
        switch_tabs(terminal, sink, "model_wait_buffer", index)

        def cancel():
            terminal.clear_input()
            if fixture.has(token, "headers"):
                raise AssertionError("controlled wait expired")
            terminal.until(
                lambda: "正在生成回复" in terminal.visible(), "generating anchor"
            )
            agents = active(terminal)
            if len(agents) != 1:
                raise AssertionError("expected one active run")
            runs = [r for r in terminal.snapshot().get("runs", {}).values()
                    if r.get("agent") == agents[0]["id"]]
            run_id = max(runs, key=lambda r: int(r["id"]))["id"]
            return {
                "injected_header_wait_ms": 2000,
                **cancel_observation(terminal, run_id),
            }

        terminal.attempt(sink, "model_wait_cancel", index, cancel, timeout=8)


def streaming(terminal, fixture, sink, count):
    token = unique("PERF_stream_")
    terminal.submit(token)
    terminal.until(
        lambda: fixture.has(token, "chunk") and token + "_0000" in terminal.visible(),
        "stream visible",
    )
    for index in range(count):
        input_event(
            terminal,
            sink,
            "stream_input",
            index,
            lambda: not fixture.has(token, "done") and bool(active(terminal)),
        )
    terminal.clear_input()
    terminal.send("\x1b")
    terminal.until(lambda: not active(terminal), "stream cancelled")


def tool_wait(terminal, fixture, sink, count):
    terminal.submit("/yolo on --workspace")
    terminal.until(
        lambda: (
            terminal.snapshot().get("approval", {}).get("workspace", {}).get("yolo")
        ),
        "temporary yolo",
    )
    terminal.submit(unique("PERF_tool_"))

    def running():
        return any(
            t.get("state") == "running" for t in terminal.snapshot().get("tools", [])
        )

    terminal.until(running, "tool running")
    for index in range(count):
        input_event(terminal, sink, "tool_wait_input", index, running)
    terminal.clear_input()
    terminal.send("\x03")
    terminal.until(lambda: not active(terminal), "tool cancellation", 10)


def top_line(terminal):
    matches = re.findall(r"LINE_(\d{4})", terminal.visible())
    return int(matches[0]) if matches else None


def long_history(terminal, fixture, sink, count):
    token = unique("PERF_long_")
    terminal.submit(token)
    terminal.until(lambda: "END_" + token in terminal.visible(), "long reply", 30)
    terminal.until(lambda: not active(terminal), "long reply idle")
    terminal.until(lambda: "本轮会话已完成" in terminal.visible(),
                   "completion frame before wheel baseline")
    for index in range(count):

        def wheel():
            before = top_line(terminal)
            if before is None:
                raise AssertionError("source anchor missing")
            result = terminal.measure(
                b"\x1b[<64;50;10M",
                lambda: top_line(terminal) is not None and top_line(terminal) < before,
                "wheel source anchor",
            )
            return {"before_line": before, "after_line": top_line(terminal), **result}

        terminal.attempt(sink, "long_history_wheel", index, wheel)
    for index in range(count):
        columns, rows = (100, 36) if index % 2 == 0 else (120, 35)
        before = terminal.visible()

        def resize():
            terminal.set_size(columns, rows)
            os.kill(terminal.process.pid, signal.SIGWINCH)

        terminal.attempt(
            sink,
            "long_history_resize",
            index,
            lambda: {
                "columns": columns,
                "rows": rows,
                **terminal.measure(
                    b"",
                    lambda: (
                        terminal.screen.buffer[rows - 8][columns - 1].data == "─"
                        and terminal.visible() != before
                    ),
                    "resize redrawn",
                    action=resize,
                ),
            },
        )


def editor_identity(terminal, agents, *, pending=False):
    tab = r"[●○] 输入 [1-9][0-9]*"
    rows = [line for line in terminal.visible().splitlines()
            if re.fullmatch(rf"\s*│?\s*{tab}(?: +{tab})* *│?\s*", line)]
    if pending and not rows:
        return None
    if len(rows) != 1:
        raise AssertionError("expected exactly one complete input tabs row")
    selected = re.findall(r"● 输入 ([1-9][0-9]*)(?= |│|$)", rows[0])
    if len(selected) != 1:
        raise AssertionError("expected exactly one selected input agent ID")
    matches = [a for a in agents if str(a["id"]) == selected[0]]
    if len(matches) != 1:
        raise AssertionError("selected input agent ID has no unique Journal agent")
    return matches[0]


def footer_coherent(terminal, agent):
    lines = terminal.visible().splitlines()
    if not lines:
        return False
    return re.match(
        rf"^\s*\[[^\]\r\n]+\] {re.escape(agent['name'])} +"
        rf"{re.escape(agent['model'])} · thinking ", lines[-1]
    ) is not None


def editor_selected(terminal, agents, target):
    selected = editor_identity(terminal, agents, pending=True)
    return (selected is not None and selected["id"] == target["id"]
            and footer_coherent(terminal, target))


def editor_ready(terminal, agents):
    selected = editor_identity(terminal, agents, pending=True)
    return selected is not None and footer_coherent(terminal, selected)


def agent_switch(terminal, sink, scenario, index, draft, drafts, busy_count):
    def operation():
        agents = sorted(
            terminal.snapshot().get("agents", {}).values(), key=lambda a: int(a["id"])
        )
        if len(agents) != 2 or len(active(terminal)) != busy_count:
            raise AssertionError("agent pair prerequisite expired")
        source = editor_identity(terminal, agents)
        target = next(a for a in agents if a["id"] != source["id"])
        drafts[source["id"]] = draft
        expected = drafts.get(target["id"], "")
        key = b"\x1b[1;3A" if int(target["id"]) < int(source["id"]) else b"\x1b[1;3B"

        def switched():
            return (
                editor_selected(terminal, agents, target)
                and draft not in terminal.visible()
                and (not expected or expected in terminal.visible())
            )

        result = terminal.measure(key, switched, "target identity and draft")
        return {
            "source_agent": source["id"],
            "target_agent": target["id"],
            "expected_draft": expected,
            "busy_agents": busy_count,
            **result,
        }

    return terminal.attempt(sink, scenario, index, operation)


def multi_agent(terminal, fixture, sink, count):
    terminal.submit(unique("PERF_stream_"))
    terminal.until(lambda: len(active(terminal)) == 1, "first busy agent")
    initial = list(terminal.snapshot().get("agents", {}).values())
    if len(initial) != 1:
        raise AssertionError("expected one initial editor agent")
    terminal.until(lambda: footer_coherent(terminal, initial[0]),
                   "initial sole-agent footer coherent")
    terminal.submit("/agent PerfSecond fixture")
    terminal.until(
        lambda: len(terminal.snapshot().get("agents", {})) == 2, "second agent created"
    )
    # Journal确认与界面发布分别等待；导航使用界面当时已接收的目录。
    terminal.until(lambda: "PerfSecond" in terminal.visible(),
                   "second agent published to UI")
    agents = list(terminal.snapshot()["agents"].values())
    targets = [a for a in agents if a["name"] == "PerfSecond"]
    if len(targets) != 1:
        raise AssertionError("expected one PerfSecond Journal agent")
    # 第二输入Buffer按选择惰性建立，选择后才具有可核验的双tab身份行。
    terminal.send("\x1b[1;3B")
    terminal.until(lambda: editor_selected(terminal, agents, targets[0]),
                   "new agent editor selected and footer coherent")
    terminal.submit(unique("PERF_stream_"))
    terminal.until(lambda: len(active(terminal)) == 2, "two concurrent agents")
    drafts = {}
    for index in range(count):
        draft = input_event(
            terminal,
            sink,
            "parallel_busy_input",
            index,
            lambda: len(active(terminal)) == 2,
        )
        agent_switch(terminal, sink, "parallel_agent_switch", index, draft, drafts, 2)
    terminal.clear_input()
    source = editor_identity(terminal, list(terminal.snapshot()["agents"].values()))
    drafts[source["id"]] = ""
    terminal.send("\x1b")
    terminal.until(lambda: len(active(terminal)) == 1, "one busy one idle")
    for index in range(count):
        draft = input_event(
            terminal,
            sink,
            "parallel_busy_idle_input",
            index,
            lambda: len(active(terminal)) == 1,
        )
        agent_switch(
            terminal, sink, "parallel_busy_idle_agent_switch", index, draft, drafts, 1
        )
        switch_tabs(terminal, sink, "parallel_busy_idle_buffer", index)


def layout(terminal, fixture, sink, count):
    for index in range(-2, count):
        token = unique("LAYOUT")
        terminal.clear_input()
        terminal.send(token)
        terminal.until(lambda: terminal.visible().count(token) == 1, "unique layout draft")
        group = "layout_split_warmup" if index < 0 else "layout_split"
        terminal.attempt(sink, group, index, lambda: {
            "sentinel": token, "warmup": index < 0, **terminal.measure(
                b"\x17v", lambda: terminal.visible().count(token) == 2,
                "same-buffer split draft visible twice")})
        terminal.send("\x17c")
        terminal.until(lambda: terminal.visible().count(token) == 1,
                       "split window closed")


def candidates(terminal, fixture, sink, count):
    for index in range(-2, count):
        token = unique("CAND")
        terminal.clear_input()
        terminal.until(lambda: "斜杠命令" not in terminal.visible(), "candidate absent")
        payload = f"/agent {token} f".encode()
        baseline = terminal.visible().count("fixture")
        group = "candidate_visible_warmup" if index < 0 else "candidate_visible"
        terminal.attempt(sink, group, index, lambda: {
            "sentinel": token, "warmup": index < 0, **terminal.measure(payload,
                lambda: token in terminal.visible() and terminal.visible().count("fixture") > baseline
                and "角色" in terminal.visible(), "unique role candidate visible")})
        terminal.send("\x1b")
        terminal.until(lambda: terminal.visible().count("fixture") == baseline,
                       "candidate overlay cleared by Esc")
        terminal.clear_input()


SCENARIOS = {
    "idle": idle,
    "model_wait": model_wait,
    "stream": streaming,
    "tool_wait": tool_wait,
    "long_history": long_history,
    "multi_agent": multi_agent,
    "layout": layout,
    "candidates": candidates,
}
