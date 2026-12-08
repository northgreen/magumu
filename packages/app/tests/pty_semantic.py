#!/usr/bin/env python3
"""2026生产PTY：语义HTTP、Git档案、显式checker与持续输入尾延迟

直接使用已构建宿主，不启动Cargo或编译模块。所有项目、HOME/XDG、Journal、
Git配置及伪密钥均隔离；仅监听127.0.0.1，不访问付费服务。

运行：python3 packages/app/tests/pty_semantic.py
固定宿主：MAGUMU_PTY_BINARY=/tmp/host python3 packages/app/tests/pty_semantic.py
可选MAGUMU_SEMANTIC_EVIDENCE指定JSON证据路径（默认只打印，不保留临时目录）。
"""

import hashlib
import json
import math
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile
import time

from fixtures.semantic_pty_support import (
    FACT,
    GIT_BODY,
    GIT_NEEDLE,
    NOTE,
    QUERY,
    Loopback,
    Terminal,
    environment,
)

ROOT = Path(__file__).resolve().parents[3]
COMMON = Path(subprocess.check_output([
    "git", "-C", str(ROOT), "rev-parse",
    "--path-format=absolute", "--git-common-dir",
], text=True).strip())
BINARY = Path(
    os.environ.get("MAGUMU_PTY_BINARY")
    or os.environ.get("MAGUMU_TEST_BINARY")
    or os.environ.get("MAGUMU_BIN")
    or str(COMMON.parent / "target/debug/magumu")
).resolve()
SAMPLE_COUNT = 24
INTER_KEY_SECONDS = 0.015


def semantic_model(origin, operation, dimensions):
    """构造完整受限语义模型配置，端点仅来自本地回环夹具。"""
    return {
        "provider": "local",
        "endpoint": origin + "/" + operation,
        "model": ("embedding-local" if operation == "embeddings" else "rerank-local"),
        "interface": "knowledge.semantic/v1",
        "dimensions": dimensions,
        "generation": 1,
        "timeout_ms": 12000,
        "max_input_bytes": 4096,
        "window_ms": 86400000,
        "window_tokens": 65536,
        "window_money_micros": 0,
        "price_per_million_micros": 0,
    }


def configuration(origin, checker=False):
    """关闭阶段也显式填写完整knowledge，独立于retrieval开关。"""
    config = {
        "roles": [
            {
                "name": "reader",
                "system_prompt": "本地生产语义PTY验收",
                "tools": ["ctx_memory", "ctx_search", "ctx_expand", "ctx_note"],
                "write": True,
                "confirm_write": False,
            }
        ],
        "providers": [
            {
                "name": "local",
                "adapter": "openai-chat-completions",
                "endpoint": origin + "/chat",
                "api_key_env": "MAGUMU_SEMANTIC_FIXTURE_KEY",
                "max_concurrent": 2,
                "models": [
                    {
                        "name": "chat",
                        "model": (
                            "frontend-condition" if checker else "frontend-semantic"
                        ),
                        "context_length": 65536,
                        "max_output_tokens": 4096,
                    },
                    {
                        "name": "maintenance",
                        "model": "maintenance",
                        "context_length": 65536,
                        "max_output_tokens": 1024,
                    },
                ],
            }
        ],
        "knowledge": {
            "enabled": checker,
            "model": "local/maintenance",
            "schedule_ms": 800,
            "lease_ms": 120000,
            "window_ms": 86400000,
            "max_request_tokens": 16384,
            "window_tokens": 2097152,
            "window_money_micros": 0,
            "price_per_million_micros": 0,
        },
        "retrieval": {
            "embedding": None,
            "rerank": None,
            "git": None,
            "conditions": [],
        },
    }
    if checker:
        config["retrieval"]["conditions"] = [
            {
                "checker": "http_status",
                "interface": "builtin",
                "tools": ["http.head"],
                "http_origins": [origin],
                "timeout_ms": 2000,
                "interval_ms": 800,
            }
        ]
    else:
        config["retrieval"].update(
            {
                "embedding": semantic_model(origin, "embeddings", 2),
                "rerank": semantic_model(origin, "rerank", 1),
                "git": {
                    "limit": 10,
                    "before_unix_seconds": 1800000000,
                    "timeout_ms": 3000,
                },
            }
        )
    return config


def create_commit(root, project):
    """真实Git子进程只在临时项目内工作，作者与时间固定，无shell。"""
    env = environment(root)
    env.update(
        {
            "GIT_AUTHOR_DATE": "2026-11-22T00:00:00Z",
            "GIT_COMMITTER_DATE": "2026-11-22T00:00:00Z",
        }
    )

    def git(*arguments):
        result = subprocess.run(
            ["git", "-C", str(project), *arguments],
            env=env,
            text=True,
            capture_output=True,
            timeout=10,
            check=True,
        )
        return result.stdout.strip()

    git("init", "--quiet")
    git(
        "-c",
        "user.name=PTY Fixture",
        "-c",
        "user.email=pty@local",
        "-c",
        "commit.gpgsign=false",
        "-c",
        "core.hooksPath=/dev/null",
        "commit",
        "--allow-empty",
        "--quiet",
        "-m",
        GIT_NEEDLE,
        "-m",
        GIT_BODY,
    )
    return git("rev-parse", "HEAD")


def observe_quiet(terminal, fixture, seconds, expected):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        terminal.pump()
        fixture.check()
        assert len(fixture.requests) == expected, (
            "显式关闭后台期间出现额外HTTP",
            fixture.requests,
        )
        assert terminal.process.poll() is None, terminal.visible()


def input_samples(terminal, label, gate=None):
    """固定节拍持续发送，不等单键回显后才发送下一键。

    每个样本从os.write前计时，到完整前缀第一次出现在VT屏幕；若一次重绘
    合并多键，以同次真实观察时间计入各键延迟，不伪造中间帧。
    """
    prefix = label + "_"
    terminal.send(prefix)
    terminal.wait_text(prefix)
    letters = "abcdefghijklmnopqrstuvwx"
    sent = []
    observed = []
    start = time.perf_counter()
    deadline = start + 5
    while len(observed) < SAMPLE_COUNT:
        now = time.perf_counter()
        assert now < deadline, (
            "持续输入丢键/未重绘",
            label,
            terminal.visible(),
        )
        if len(sent) < SAMPLE_COUNT and now >= (start + len(sent) * INTER_KEY_SECONDS):
            sent.append(time.perf_counter())
            terminal.send(letters[len(sent) - 1])
        terminal.pump(timeout=0.002)
        screen = terminal.visible()
        observed_at = time.perf_counter()
        while len(observed) < len(sent):
            count = len(observed) + 1
            if prefix + letters[:count] not in screen:
                break
            observed.append((observed_at - sent[count - 1]) * 1000)
        if gate is not None:
            assert not gate.is_set(), "采样必须覆盖实际在途HTTP"
    full = prefix + letters
    assert full in terminal.visible(), terminal.visible()
    terminal.send("\x7f" * len(full))
    terminal.until(lambda: prefix not in terminal.visible(), "物理退格清空草稿")
    return observed


def percentiles(samples):
    ordered = sorted(samples)
    return {
        "count": len(samples),
        **{
            f"p{n}_ms": round(ordered[math.ceil(len(ordered) * n / 100) - 1], 3)
            for n in (50, 95, 99)
        },
        "max_ms": round(max(samples), 3),
        "samples_ms": [round(value, 3) for value in samples],
    }


def entries(root):
    databases = list((root / "state/magumu/knowledge").glob("*.sqlite3"))
    assert len(databases) == 1, databases
    with sqlite3.connect(databases[0].as_uri() + "?mode=ro", uri=True) as db:
        assert db.execute("PRAGMA user_version").fetchone()[0] == 3
        return [
            json.loads(row[0])
            for row in db.execute("SELECT payload FROM entries ORDER BY id")
        ]


def semantic_and_git(root, fixture, evidence):
    project = root / "project"
    project.mkdir(parents=True)
    fixture.git_oid = create_commit(root, project)
    terminal = Terminal(root, project, BINARY, configuration(fixture.origin))
    try:
        terminal.wait_text("Builder")
        observe_quiet(terminal, fixture, 1.0, 0)
        evidence["idle_input"] = percentiles(input_samples(terminal, "IDLE"))
        assert not fixture.requests, "空闲输入不能触发模型/维护请求"
        terminal.submit("record a shared project fact and finish")
        terminal.wait_text("PTY_FACT_WRITTEN_OK")
        terminal.completed(1)
        writer = next(iter(terminal.snapshot()["agents"].values()))
        assert len(fixture.requests) == 2, fixture.requests
        # 通过真实命令创建独立reader，Alt+Down选择它；不改Snapshot或知识库。
        terminal.submit("/agent SemanticReader reader")
        terminal.wait_text("SemanticReader")
        terminal.until(
            lambda: len(terminal.snapshot()["agents"]) == 2,
            "真实命令创建第二个agent",
        )
        reader = next(
            agent
            for agent in terminal.snapshot()["agents"].values()
            if agent["name"] == "SemanticReader"
        )
        assert writer["id"] != reader["id"]
        assert writer["session"] != reader["session"]
        # Journal可先于UI发布，先确认新agent已进入可导航的侧栏。
        terminal.wait_text(f"{reader['id']} {reader['name']}")
        # navigate_agent仅重绑焦点Window，每次动作均等待真实footer。
        for keys, mode, agent in (
            ("\x1b[1;3B", "edit", reader),
            ("\x17w", "browse", reader),
            ("\x17w", "browse", writer),
            ("\x1b[1;3B", "browse", reader),
            ("\x17w", "edit", reader),
        ):
            terminal.send(keys)
            terminal.wait_text(f"[{mode}] {agent['name']}")
        terminal.submit("retrieve unseen shared project semantic evidence")
        rounds = []
        for index, expected_path in enumerate(
            ("/embeddings", "/embeddings", "/rerank")
        ):

            def pending():
                fixture.check()
                return len(fixture.gates) > index

            terminal.until(pending, expected_path + "真实远端挂起")
            path, gate = fixture.gates[index]
            assert path == expected_path, fixture.gates
            samples = input_samples(terminal, f"HTTP{index}", gate)
            rounds.append({"path": path, **percentiles(samples)})
            gate.set()
        terminal.wait_text("PTY_SEMANTIC_RESULT_OK")
        terminal.completed(2)
        runs = list(terminal.snapshot()["runs"].values())
        assert {run["agent"] for run in runs} == {writer["id"], reader["id"]}
        evidence["cross_agent_fact"] = {
            "writer_agent": writer["id"],
            "writer_session": writer["session"],
            "reader_agent": reader["id"],
            "reader_session": reader["session"],
            "writer_completed_before_reader_creation": True,
            "reader_first_http_contains_fact": FACT in json.dumps(
                [body for path, body in fixture.requests if path == "/chat"][2]
                ["messages"], ensure_ascii=False
            ),
            "reader_tool_result": FACT,
        }
        evidence["screens"]["cross_agent_search"] = terminal.visible()
        fixture.check()
        assert len(fixture.requests) == 7, fixture.requests
        semantic_requests = [
            body for path, body in fixture.requests if path == "/embeddings"
        ]
        assert [body["input"] for body in semantic_requests] == [FACT, QUERY]
        evidence["semantic_http_input_rounds"] = rounds
        all_samples = [sample for row in rounds for sample in row["samples_ms"]]
        evidence["loaded_input"] = percentiles(all_samples)
        # 小规模Linux回归门限；不是跨平台生产SLO。保存原始样本便于复核。
        for stats in (evidence["idle_input"], evidence["loaded_input"]):
            assert stats["p95_ms"] <= 500, stats
            assert stats["p99_ms"] <= 750, stats
            assert stats["max_ms"] <= 2000, stats
        observe_quiet(terminal, fixture, 0.5, 7)
        terminal.submit("retrieve the original git archive and expand its body")
        terminal.wait_text("PTY_GIT_EXPANDED_OK")
        terminal.completed(3)
        fixture.check()
        assert fixture.chats["frontend-semantic"] == 7
        assert len(fixture.requests) == 10, fixture.requests
        assert len(fixture.gates) == 3, "Git原文检索不能触发额外语义HTTP"
        assert len(entries(root)) == 1
        assert entries(root)[0]["content"] == FACT, "Git档案不能变成Memory"
        observe_quiet(terminal, fixture, 0.5, 10)
        evidence["screens"]["semantic_and_git"] = terminal.visible()
        evidence["git_oid"] = fixture.git_oid
        evidence["disabled_background_requests"] = 0
        terminal.close()
    finally:
        terminal.dispose()


def registered_checker(root, fixture, evidence):
    project = root / "project"
    project.mkdir(parents=True)
    disabled = configuration(fixture.origin, checker=True)
    disabled["knowledge"]["enabled"] = False
    terminal = Terminal(
        root,
        project,
        BINARY,
        disabled,
    )
    try:
        terminal.wait_text("Builder")
        observe_quiet(terminal, fixture, 0.5, 10)
        terminal.submit("write the explicitly registered external-condition note")
        terminal.wait_text("PTY_NOTE_PENDING_OK")
        terminal.completed(1)
        assert len(fixture.requests) == 12, fixture.requests
        before = next(entry for entry in entries(root) if entry["content"] == NOTE)
        assert before["state"] == "Pending", before
        # 注册存在且note已Pending；跨两个未来调度周期仍没有HEAD或维护模型请求。
        observe_quiet(terminal, fixture, 1.8, 12)
        assert not any(path == "/condition-ready" for path, _ in fixture.requests)
        terminal.close()
    finally:
        terminal.dispose()

    # 只在显式配置开启后重启；保留同一个Journal/session，不重新写note或重放工具。
    terminal = Terminal(
        root,
        project,
        BINARY,
        configuration(fixture.origin, checker=True),
    )
    try:
        terminal.wait_text("Builder")

        def observed_pending():
            fixture.check()
            return any(
                path == "/condition-ready" and body["status"] == 503
                for path, body in fixture.requests
            )

        terminal.until(observed_pending, "真实HEAD观测未成立条件")
        pending = next(entry for entry in entries(root) if entry["content"] == NOTE)
        assert pending["state"] == "Pending", pending
        assert pending["id"] == before["id"]
        assert fixture.chats["frontend-condition"] == 2, "重启不能重放前台模型"
        fixture.ready.set()

        def surfaced():
            fixture.check()
            return any(
                entry["content"] == NOTE and entry["state"] == "Ready"
                for entry in entries(root)
            )

        terminal.until(surfaced, "外部HTTP信号使持久note Ready")
        after = next(entry for entry in entries(root) if entry["content"] == NOTE)
        assert after["revision"] == before["revision"] + 1, after
        assert "204" in after["verification"]["Verified"]["evidence"], after
        assert any(
            path == "/condition-ready" and body["status"] == 204
            for path, body in fixture.requests
        )
        terminal.submit("read the now ready note from its actual tool result")
        terminal.wait_text("PTY_REGISTERED_CHECKER_READY_OK")
        terminal.completed(2)
        fixture.check()
        assert fixture.chats["frontend-condition"] == 4
        assert len(fixture.gates) == 3, "checker阶段不装配embedding/rerank"
        evidence["screens"]["registered_checker"] = terminal.visible()
        evidence["condition_transition"] = {
            "before": before["state"],
            "after": after["state"],
            "disabled_pending_http_requests": 0,
            "revision": after["revision"],
            "evidence": after["verification"]["Verified"]["evidence"],
        }
        terminal.close()
    finally:
        terminal.dispose()


def main():
    """按阶段验证语义/Git/checker与输入延迟，固定宿主摘要并回收临时数据。"""
    assert BINARY.is_file(), f"主agent需先构建宿主：{BINARY}"
    digest = hashlib.sha256(BINARY.read_bytes()).hexdigest()
    evidence = {
        "date": "2026-11-23",
        "host_sha256": digest,
        "measurement": "PTY write -> pyte VT screen, 15ms paced keys",
        "scope": "Linux small-scale, 24 idle + 72 in-flight key samples",
        "screens": {},
    }
    fixture = Loopback()
    try:
        with tempfile.TemporaryDirectory(prefix="magumu-semantic-pty-") as temporary:
            root = Path(temporary)
            semantic_and_git(root / "semantic", fixture, evidence)
            registered_checker(root / "condition", fixture, evidence)
            fixture.check()
            assert hashlib.sha256(BINARY.read_bytes()).hexdigest() == digest
            evidence["requests"] = [
                {
                    "path": path,
                    "model": body.get("model"),
                    "status": body.get("status"),
                }
                for path, body in fixture.requests
            ]
            evidence["frontend_chat_counts"] = fixture.chats
    finally:
        fixture.close()
    report = json.dumps(evidence, ensure_ascii=False, indent=2)
    output = os.environ.get("MAGUMU_SEMANTIC_EVIDENCE")
    if output:
        Path(output).write_text(report + "\n", encoding="utf-8")
    print(report)


if __name__ == "__main__":
    main()
