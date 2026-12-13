#!/usr/bin/env python3
"""在真实终端中恢复工作区失效的 Agent，观察模型实际收到的诊断。"""

import json
from pathlib import Path
import subprocess
import tempfile

from fixtures.semantic_pty_support import Terminal, environment
from pty_agent_lifecycle import BINARY, Model


def submit(terminal, text):
    terminal.send("\x17i")
    terminal.wait_text("[edit]")
    terminal.send("\x03")
    terminal.submit(text)


def scenario(root, model, unreadable_instructions=False):
    root.mkdir()
    project = root / "project"
    project.mkdir()
    workspace = project / "agent-recovery-workspace"
    workspace.mkdir()
    instructions = workspace / "AGENTS.md"
    if unreadable_instructions:
        instructions.write_text("项目指令权限回归\n", encoding="utf-8")
    sibling = root / "stale-jj-sibling"
    env = environment(root)
    subprocess.run(["jj", "git", "init", str(project)], env=env, check=True)
    subprocess.run(
        ["jj", "-R", str(project), "workspace", "add", str(sibling)],
        env=env,
        check=True,
    )
    sibling.rename(root / "old-jj-sibling")
    server = f"http://127.0.0.1:{model.server.server_port}"
    config = {
        "default_model": "fixture/local",
        "roles": [{"name": "fixture", "system_prompt": "Workspace recovery"}],
        "providers": [
            {
                "name": "fixture",
                "adapter": "openai-chat-completions",
                "endpoint": f"{server}/v1/chat/completions",
                "models": [{"model": "local", "context_length": 131072}],
            }
        ],
    }
    first = Terminal(root, project, BINARY, config)
    try:
        first.until(lambda: (first.snapshot() or {}).get("agents"), "初始 Agent")
        healthy = next(iter(first.snapshot()["agents"]))
        first.wait_text("Builder")
        create = f"/agent create RECOVERY fixture fixture/local {workspace}"
        submit(first, create)

        def created():
            agents = (first.snapshot() or {}).get("agents", {})
            return next(
                (
                    str(agent["id"])
                    for agent in agents.values()
                    if agent["name"] == "RECOVERY"
                ),
                None,
            )

        first.until(created, "已持久化的 Agent")
        affected = created()
        saved = first.snapshot()["agents"][affected]
        submit(first, f"/agent switch {affected}")
        submit(first, "history-before-workspace-loss")
        first.completed(1)
        first.close()
    finally:
        first.dispose()

    if unreadable_instructions:
        instructions.chmod(0)
        failed_path = instructions
        reason = "访问权限不足"
    else:
        workspace.rmdir()
        failed_path = workspace
        reason = "路径不存在"
        startup = subprocess.run(
            [str(BINARY), "--workspace", str(workspace), "--headless"],
            cwd=project,
            env=env,
            capture_output=True,
            text=True,
            timeout=10,
        )
        assert startup.returncode == 1, startup
        assert str(workspace) in startup.stderr and reason in startup.stderr
    model.requests.clear()

    restored = Terminal(root, project, BINARY, config)
    try:
        restored.wait_text("工作区不可用")
        submit(restored, f"/agent switch {affected}")
        restored.wait_text(workspace.name)
        restored.wait_text("AGENT_LIFECYCLE_VISIBLE_REPLY")
        restored.wait_text(reason)
        restored.wait_text(f"/agent retry {affected}")
        submit(restored, f"/agent retry {affected}")
        assert not model.requests
        submit(restored, "blocked-recovery-run")
        assert len(restored.snapshot()["runs"]) == 1
        assert not model.requests
        submit(restored, f"/agent switch {healthy}")
        submit(restored, "healthy-after-restore")
        restored.completed(2)
        assert all(
            "blocked-recovery-run" not in json.dumps(request)
            for request in model.requests
        )
        assert "宿主工作区恢复通知" not in json.dumps(
            model.requests[0], ensure_ascii=False
        )
        current = restored.snapshot()["agents"][affected]
        for field in ("workspace", "session", "enabled", "queue"):
            assert current[field] == saved[field], (field, current, saved)

        if unreadable_instructions:
            instructions.chmod(0o600)
        else:
            workspace.mkdir()
        submit(restored, f"/agent retry {affected}")
        restored.until(
            lambda: "工作区不可用" not in restored.visible(), "重试后清除故障"
        )
        submit(restored, "healthy-after-retry")
        restored.completed(3)
        submit(restored, f"/agent switch {affected}")
        submit(restored, "first-recovered-run")
        restored.completed(4)
        submit(restored, "second-recovered-run")
        restored.completed(5)
        assert len(model.requests) == 4, model.requests
        notice = "宿主工作区恢复通知"
        for index, request in enumerate(model.requests):
            notices = [
                message
                for message in request["messages"]
                if notice in json.dumps(message, ensure_ascii=False)
            ]
            assert len(notices) == int(index == 2), (index, notices)
            if notices:
                assert notices[0]["role"] != "user", notices
                body = json.dumps(notices[0], ensure_ascii=False)
                assert str(failed_path) in body and reason in body, body
        restored.close()
    finally:
        restored.dispose()


if __name__ == "__main__":
    model = Model()
    try:
        with tempfile.TemporaryDirectory(prefix="magumu-recovery-") as directory:
            root = Path(directory)
            scenario(root / "missing", model)
            permissions = root / "permissions"
            scenario(permissions, model, unreadable_instructions=True)
    finally:
        model.close()
    print("工作区恢复 PTY 验证通过")
