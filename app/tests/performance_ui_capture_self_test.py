#!/usr/bin/env python3
"""清理观察器的纯 VT 属性回归；直接运行，无需宿主构建。"""

import json
from pathlib import Path
import random
import string
import tempfile
import unittest

import pyte

from performance_ui_capture import Capture, input_region


def terminal_view(rng, draft=None):
    """生成移动表头与预算边界，所有身份和草稿均按轮次生成。"""
    width = rng.randrange(90, 150)
    height = rng.randrange(20, 45)
    header = rng.randrange(5, height - 7)
    budget = header + rng.randrange(3, 6)
    editor_id = str(rng.randrange(1, 10000))
    other_id = str(int(editor_id) + 1)
    name = "Agent" + editor_id
    if draft is None:
        draft = "".join(rng.choices(string.ascii_letters, k=rng.randrange(30)))
    screen = pyte.Screen(width, height)
    stream = pyte.Stream(screen)

    def put(row, text):
        stream.feed(f"\x1b[{row + 1};1H\x1b[2K" + text)

    put(header, f"● 输入 {editor_id} ○ 输入 {other_id}")
    put(header + 1, draft)
    put(budget, " 缓存 — · 请求估算 1.7%")
    put(height - 1, f" [edit] {name}  local/test · thinking model · test")
    stream.feed(f"\x1b[{header + 2};{len(draft) + 1}H")
    agent = {"id": int(editor_id), "name": name, "model": "local/test"}
    agents = {editor_id: agent}
    return screen, stream, put, agents, header, budget, draft


class InputRegionTests(unittest.TestCase):
    """随机布局验证范围定位、危险内容拒绝和同身份清理终点。"""

    def test_layout_and_ascii_lengths(self):
        rng = random.Random()
        for _ in range(100):
            screen, _, _, agents, header, budget, draft = terminal_view(rng)
            region = input_region(screen, agents)
            self.assertEqual(region["draft"], draft)
            self.assertEqual(region["editor_id"], next(iter(agents)))
            self.assertEqual(region["layout"]["header_row"], header)
            self.assertEqual(region["layout"]["budget_row"], budget)

    def single_view(self, rng, busy=False):
        """从相同随机尺寸生成已由真实 VT 锚定的单 Agent 布局。"""
        screen, stream, put, agents, header, budget, draft = terminal_view(rng)
        agent = next(iter(agents.values()))
        agent["workspace"] = "/tmp/fixture" + str(rng.randrange(10000))
        junction = rng.randrange(1, screen.columns - 1)
        put(header - 1, "─" * junction + "┴"
            + "─" * (screen.columns - junction - 1))
        prefix = "⠋ 生成中" if busy else agent["name"] + " ·"
        put(header, f"{prefix} {agent['model']} · {agent['workspace']}")
        stream.feed(f"\x1b[{header + 2};{len(draft) + 1}H")
        return screen, stream, put, agents, header, budget, draft

    def test_single_agent_footer_layout(self):
        rng = random.Random()
        for _ in range(100):
            screen, _, _, agents, status, _, draft = self.single_view(
                rng, busy=rng.choice([True, False]),
            )
            region = input_region(screen, agents)
            self.assertEqual(region["editor_id"], next(iter(agents)))
            self.assertEqual(region["draft"], draft)
            layout = region["layout"]
            self.assertEqual(layout["identity_source"], "single_agent_footer")
            self.assertIsNone(layout["header_row"])
            self.assertEqual(layout["separator_row"], status - 1)
            self.assertEqual(layout["status_row"], status)
            self.assertEqual(layout["draft_start_row"], status + 1)

    def test_single_agent_rejects_unproven_boundaries(self):
        rng = random.Random()
        for case in range(9):
            screen, _, put, agents, status, budget, _ = self.single_view(rng)
            if case == 0:
                put(screen.lines - 1, " [edit] Wrong model")
            elif case == 1:
                put(status - 1, "")
            elif case == 2:
                screen.cursor.y = status
            elif case == 3:
                agent = next(iter(agents.values()))
                agents[str(agent["id"] + 1)] = dict(agent, id=agent["id"] + 1)
            elif case == 4:
                put(status - 1, "─" * rng.randrange(1, screen.columns - 2) + "┴")
            elif case == 5:
                put(status - 3, screen.display[status - 1])
            elif case == 6:
                put(status, "Wrong · model · workspace")
            elif case == 7:
                put(status + 2, "another draft line")
            else:
                put(budget, "")
            if case != 2:
                screen.cursor.y = status + 1
                screen.cursor.x = 0
            with self.assertRaises(AssertionError):
                input_region(screen, agents)

    def test_single_agent_identity_changes_fail(self):
        rng = random.Random()
        screen, _, put, agents, status, _, _ = self.single_view(rng)
        capture = Capture.__new__(Capture)
        capture.screen = screen
        capture.snapshot = lambda: {"agents": agents}
        original = input_region(screen, agents)
        old_id = next(iter(agents))
        new_id = str(int(old_id) + 1)
        agents[new_id] = dict(agents.pop(old_id), id=int(new_id))
        screen.cursor.y = status + 1
        with self.assertRaisesRegex(AssertionError, "identity changed"):
            capture.clear_matches(original, original["draft"])

    def test_wide_continuation_cells_keep_capture_semantics(self):
        rng = random.Random()
        screen, _, _, agents, _, _, draft = terminal_view(rng)
        cell = screen.buffer[0][0]
        screen.buffer[0][0] = cell._replace(data="")
        self.assertEqual(input_region(screen, agents)["draft"], draft)

    def test_reject_ambiguous_or_incomplete_regions(self):
        rng = random.Random()
        for case in range(8):
            for _ in range(10):
                screen, _, put, agents, header, budget, _ = terminal_view(rng)
                if case == 0:
                    put(header, "")
                elif case == 1:
                    put(header - 2, screen.display[header])
                elif case == 2:
                    put(budget, "")
                elif case == 3:
                    put(header + 2, "second line")
                elif case == 4:
                    put(header + 1, "a" * screen.columns)
                elif case == 5:
                    put(header + 1, "界")
                elif case == 6:
                    agents = {}
                else:
                    put(
                        screen.lines - 1, " [edit] Wrong  local/test · thinking",
                    )
                # 除光标位置外的条件也必须独立触发拒绝。
                screen.cursor.y = header + 1
                screen.cursor.x = 0
                with self.assertRaises(AssertionError):
                    input_region(screen, agents)

    def test_same_editor_and_exact_content(self):
        rng = random.Random()
        screen, _, put, agents, header, _, draft = terminal_view(rng)
        capture = Capture.__new__(Capture)
        capture.screen = screen
        capture.snapshot = lambda: {"agents": agents}
        region = input_region(screen, agents)
        self.assertTrue(capture.clear_matches(region, draft))
        self.assertFalse(capture.clear_matches(region, draft + "suffix"))
        put(header - 2, "fence outside editor")
        screen.cursor.y = header + 1
        screen.cursor.x = len(draft)
        self.assertFalse(capture.clear_matches(region, "fence outside editor"))
        selected = next(iter(agents))
        other = str(int(selected) + 1)
        agents[other] = dict(agents[selected], id=int(other))
        put(header, f"○ 输入 {selected} ● 输入 {other}")
        screen.cursor.y = header + 1
        screen.cursor.x = len(draft)
        with self.assertRaisesRegex(AssertionError, "identity changed"):
            capture.clear_matches(region, draft)

    def test_clear_payload_and_audit(self):
        rng = random.Random()
        for _ in range(10):
            screen, stream, _, agents, header, _, draft = terminal_view(rng)
            capture = Capture.__new__(Capture)
            capture.screen = screen
            capture.snapshot = lambda: {"agents": agents}
            capture.visible = lambda: "\n".join(screen.display)
            payloads = []

            def send(payload):
                payloads.append(payload)
                if payload != "\x17i":
                    # 纯 VT 模拟编辑结果；Delete 到擦除动作的转换独立验证长度。
                    editor_home = f"\x1b[{header + 2};1H"
                    stream.feed(
                        payload.replace("\x1b[H", editor_home)
                        .replace("\x1b[3~", "\x1b[P")
                        .replace("\x1b[200~", "")
                        .replace("\x1b[201~", "")
                    )

            def until(predicate, label, timeout=10):
                self.assertTrue(predicate(), label)

            setattr(capture, "send", send)
            setattr(capture, "until", until)
            with tempfile.TemporaryDirectory() as tmp:
                capture.root = Path(tmp)
                capture.clear_input()
                audit = capture.root / "clear-input.jsonl"
                event = json.loads(audit.read_text())
            self.assertEqual(event["status"], "pass")
            self.assertEqual(event["draft_length"], len(draft))
            self.assertEqual(payloads[1].count("\x1b[3~"), len(draft))
            self.assertIn("\x1b[200~", payloads[1])
            self.assertEqual(payloads[2].count("\x1b[3~"), 9)
            self.assertEqual(input_region(screen, agents)["draft"], "")
            self.assertNotIn("draft", event)
            self.assertEqual(event["key_count"], len(draft) + 14)

    def test_missing_header_sends_only_focus(self):
        rng = random.Random()
        screen, _, put, agents, header, _, _ = terminal_view(rng)
        put(header, "")
        agent = next(iter(agents.values()))
        agents[str(agent["id"] + 1)] = dict(agent, id=agent["id"] + 1)
        capture = Capture.__new__(Capture)
        capture.screen = screen
        capture.snapshot = lambda: {"agents": agents}
        capture.visible = lambda: "\n".join(screen.display)
        payloads = []
        setattr(capture, "send", payloads.append)
        setattr(
            capture, "until",
            lambda predicate, label: self.assertTrue(predicate()),
        )
        with tempfile.TemporaryDirectory() as tmp:
            capture.root = Path(tmp)
            with self.assertRaisesRegex(AssertionError, "header missing"):
                capture.clear_input()
            event = json.loads((capture.root / "clear-input.jsonl").read_text())
        self.assertEqual(payloads, ["\x17i"])
        self.assertEqual(event["status"], "prerequisite_failed")
        self.assertIsNone(event["editor_id"])

    def test_timeout_audit_preserves_deadline(self):
        rng = random.Random()
        screen, _, _, agents, _, _, draft = terminal_view(rng)
        capture = Capture.__new__(Capture)
        capture.screen = screen
        capture.snapshot = lambda: {"agents": agents}
        capture.visible = lambda: "\n".join(screen.display)
        setattr(capture, "send", lambda payload: None)

        def until(predicate, label, timeout=10):
            if label in ("clear editor focus", "clear stable editor frame"):
                self.assertTrue(predicate())
                return
            error = TimeoutError(label)
            setattr(error, "wait_details", {"deadline_ns": rng.randrange(10**9)})
            raise error

        setattr(capture, "until", until)
        with tempfile.TemporaryDirectory() as tmp:
            capture.root = Path(tmp)
            with self.assertRaises(TimeoutError) as raised:
                capture.clear_input()
            event = json.loads((capture.root / "clear-input.jsonl").read_text())
        self.assertEqual(event["status"], "timeout")
        self.assertEqual(
            event["wait_details"], getattr(raised.exception, "wait_details"),
        )
        self.assertEqual(event["draft_length"], len(draft))
        self.assertEqual(event["sends"][-1]["stage"], "draft_delete_and_fence")


if __name__ == "__main__":
    unittest.main()
