#!/usr/bin/env python3
"""真实UI工具循环对照：合成seed、单字符回显及稳定源锚点滚动。

显式传入冻结二进制与输出目录；首次生成workload.json，后续通过--workload
复用。每个模式隔离HOME/XDG/项目，12次真实本地进程完成后流式输出Markdown。
正式输入样本只发送一个ASCII字符，清理动作写入独立准备记录。滚轮仅在稳定
ANCHOR源行可见时测量，流式输出的其他变化不会成为滚动终点。
"""

import argparse
import hashlib
import json
import os
from pathlib import Path
import random
import re
import secrets
import select
import subprocess
import sys
import time

from performance_ui_capture import Capture
from performance_ui_fixture import Fixture


class Terminal(Capture):
    """沿用生产PTY装配，采样只保存元数据，避免逐帧全文占用磁盘。"""

    def pump(self, timeout=0.01):
        """消费PTY输出并以实际VT更新时刻标记采样终点。"""
        if not select.select([self.master], [], [], timeout)[0]:
            return None
        try:
            data = os.read(self.master, 65536)
        except OSError:
            return None
        if not data:
            return None
        self.stream.feed(data)
        stamp = time.monotonic_ns()
        self.last_frame_ns = stamp
        self.raw_bytes += len(data)
        if self.first_frame_ns is None and self.visible().strip():
            self.first_frame_ns = stamp
        return stamp

    def sidebar_idle(self):
        """读取默认 Frappe 主题下的绿色会话状态线。"""
        return any(
            cell.data == "│" and cell.fg == "a6d189"
            for cell in (self.screen.buffer[row][0] for row in range(7))
        )

    def draft(self):
        """读取固定测试终端布局中的独立输入行。"""
        return self.visible().splitlines()[-6].rstrip()

    def drain(self, seconds):
        """在指定时段持续消费终端输出，避免停止读取造成阻塞。"""
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            self.pump()

    def top_anchor(self):
        """返回对话可见区内第一个稳定源行编号。"""
        match = re.search(
            r"ANCHOR_(\d{4})",
            "\n".join(self.visible().splitlines()[4:27]),
        )
        return int(match.group(1)) if match else None

    def verify_final(self, marker):
        """正式采样结束后清空输入、滚回对话尾部并核验正文标记。"""
        started = time.monotonic_ns()
        self.send("\x17i")
        self.until(lambda: "[edit]" in self.visible(), "验收输入焦点")
        if self.draft():
            self.send("\x7f")
            self.until(lambda: self.draft() == "", "验收清空输入")
        deadline = time.monotonic() + 20
        batches = 0
        while time.monotonic() < deadline:
            # 鼠标坐标命中固定对话Window，编辑区焦点保持原样。
            if marker in "\n".join(self.visible().splitlines()[4:27]):
                return {
                    "marker": marker,
                    "start_ns": started,
                    "visible_ns": time.monotonic_ns(),
                    "wheel_batches": batches,
                }
            self.send("\x1b[<65;40;10M" * 32)
            self.drain(.1)
            batches += 1
        raise TimeoutError("最终正文尾标记未在真实UI对话区出现")


class Provider(Fixture):
    """按唯一工具回执推进，负载由同一冻结workload逐项决定。"""

    def __init__(self, destination, workload):
        """建立仅监听回环地址的合成Provider及回执状态。"""
        self.workload = workload
        self.calls = []
        self.receipts = set()
        self.phase = "tools"
        self.done = False
        self.failure = None
        super().__init__(destination)

    def respond(self, handler, body):
        """处理本地请求，将夹具异常保留给采样驱动器。"""
        try:
            self.reply(handler, body)
        except (BrokenPipeError, ConnectionResetError):
            self.event(phase="cancelled")
        except Exception as error:
            self.failure = type(error).__name__ + ": " + str(error)
            self.event(
                phase="fixture_failure", error_type=type(error).__name__,
            )

    def reply(self, handler, body):
        """核对真实工具回执，再签发下一调用或最终流式正文。"""
        for message in body.get("messages", []):
            if message.get("role") != "tool":
                continue
            identifier = message.get("tool_call_id")
            if identifier in self.calls:
                index = self.calls.index(identifier)
                marker = f"REAL_TOOL_{index + 1:02d}"
                if marker not in str(message.get("content", "")):
                    raise AssertionError("真实工具回执标记缺失")
                self.receipts.add(identifier)
        self.event(
            phase="request",
            issued=len(self.calls),
            receipts=len(self.receipts),
            request_bytes=len(json.dumps(body)),
        )
        if len(self.receipts) != len(self.calls):
            raise AssertionError("下一请求之前工具回执尚未配对")
        handler.send_response(200)
        handler.send_header("Content-Type", "text/event-stream")
        handler.end_headers()
        index = len(self.calls)
        if index < len(self.workload["tools"]):
            item = self.workload["tools"][index]
            identifier = f"synthetic_{index + 1:02d}_{item['seed']}"
            name = next(
                tool["function"]["name"]
                for tool in body["tools"]
                if tool["function"]["name"]
                in (
                    "process.exec",
                    "t_" + b"process.exec".hex(),
                )
            )
            if not index:
                self.emit(
                    handler,
                    {
                        "content": "".join(
                            f"ANCHOR_{row:04d} stable synthetic reference\n"
                            for row in range(160)
                        )
                    },
                )
            code = (
                "import random,time,pathlib;"
                f"time.sleep({item['delay_s']!r});"
                f"r=random.Random({item['seed']});"
                f"pathlib.Path('exec-{index + 1:02d}')"
                f".write_text('{identifier}');"
                f"print('REAL_TOOL_{index + 1:02d} '+''.join("
                "r.choices('abcde fghijkl mnopqrst uvwxyz',"
                f"k={item['bytes']})))"
            )
            self.calls.append(identifier)
            self.emit(
                handler,
                {
                    "tool_calls": [
                        {
                            "index": 0,
                            "id": identifier,
                            "type": "function",
                            "function": {
                                "name": name,
                                "arguments": json.dumps(
                                    {
                                        "program": sys.executable,
                                        "args": ["-c", code],
                                    }
                                ),
                            },
                        }
                    ]
                },
            )
            self.event(phase="tool_issued", index=index + 1, call_id=identifier)
        else:
            self.phase = "final"
            self.event(phase="final_started")
            for chunk in self.workload["final_chunks"]:
                self.emit(handler, {"content": chunk})
                if self.stop.wait(0.06):
                    return
            self.done = True
            self.event(phase="final_completed", receipts=len(self.receipts))
        handler.wfile.write(b"data: [DONE]\n\n")
        handler.wfile.flush()

    def config(self):
        """使用本地模型配置和充足上下文预算执行冻结负载。"""
        config = super().config()
        config["providers"][0]["models"][0]["context_length"] = 4194304
        return config


def workload(seed):
    """同一随机seed完整决定进程结果长度、内容、等待和最终文本。"""
    rng = random.Random(seed)
    tools = [
        {
            "seed": rng.randrange(2**32),
            "bytes": rng.randrange(800, 24001),
            "delay_s": rng.uniform(0.04, 0.14),
        }
        for _ in range(12)
    ]
    chunks = []
    for block in range(150):
        text = f"\n## 合成章节 {block}\n\n"
        text += "".join(
            f"- item {block}_{row}: "
            + "".join(rng.choices("abcdef ghijkl mnopqrst uvwxyz", k=66))
            + "\n"
            for row in range(5)
        )
        text += (
            "\n```rust\n"
            + "".join(
                f"let item_{block}_{row} = {rng.randrange(1000000)};\n"
                for row in range(5)
            )
            + "```\n"
        )
        chunks.append(text)
    chunks.append("\nFINAL_SYNTHETIC_COMPLETE\n")
    return {"format": 1, "seed": seed, "tools": tools, "final_chunks": chunks}


def summary(values):
    """最近秩分位数，保留样本量与最大值。"""
    import math

    values = sorted(values)
    if not values:
        return {"n": 0}
    return {
        "n": len(values),
        "p50_ms": values[math.ceil(len(values) * 0.5) - 1],
        "p95_ms": values[math.ceil(len(values) * 0.95) - 1],
        "max_ms": values[-1],
    }


def run(binary, root, load, memory):
    """隔离执行单个模式，分别保存正式样本和准备动作。"""
    root.mkdir()
    provider = Provider(root / "provider.jsonl", load)
    preparation = []
    result = {
        "mode": "memory" if memory else "persistent",
        "seed": load["seed"],
        "samples": [],
        "unix_minus_mono_ns": time.time_ns() - time.monotonic_ns(),
    }
    wrapper = root / "memory.py"
    wrapper.write_text(
        "import os,sys\na=sys.argv[1:]\ni=a.index('--journal');"
        "del a[i:i+2];a.append('--memory');os.execv(a[0],a)\n"
    )
    terminal = None
    try:
        terminal = Terminal(
            binary,
            root / "ui",
            provider.config(),
            debug=True,
            perf=True,
            prefix=(sys.executable, str(wrapper)) if memory else (),
            observe_metrics=False,
        )
        result["binary"] = terminal.binary_proof
        terminal.until(lambda: "[edit]" in terminal.visible(), "首屏", 40)
        terminal.drain(0.2)
        terminal.submit("/yolo on --workspace")
        terminal.drain(1.5)
        terminal.submit("执行合成工具循环，然后完成最终报告")
        began = time.monotonic()
        due = began
        index = 0
        scroll_ready = False
        while time.monotonic() - began < 180:
            terminal.pump()
            if provider.failure:
                raise RuntimeError(provider.failure)
            if provider.done and terminal.sidebar_idle():
                break
            if time.monotonic() < due:
                continue
            due = time.monotonic() + 0.3
            # 清理阶段独立记录，正式样本开始前确认编辑行为空。
            if terminal.draft():
                stamp = time.monotonic_ns()
                terminal.send("\x7f")
                terminal.until(lambda: terminal.draft() == "", "清理输入", 10)
                preparation.append(
                    {
                        "kind": "erase", "start_ns": stamp,
                        "end_ns": time.monotonic_ns(),
                    }
                )
            char = chr(ord("A") + index % 26)
            sample = {
                "kind": "input",
                "phase": provider.phase,
                "index": index,
                "issued": len(provider.calls),
                "receipts": len(provider.receipts),
            }
            sample.update(
                terminal.measure(
                    char.encode(),
                    lambda: terminal.draft() == char,
                    "单字符回显",
                    timeout=10,
                )
            )
            result["samples"].append(sample)
            # 稳定锚点准备不进入正式滚动样本。
            anchor = terminal.top_anchor()
            if not scroll_ready and anchor is None:
                terminal.send("\x1b[<64;40;10M" * 8)
                terminal.drain(.06)
                anchor = terminal.top_anchor()
                preparation.append({"kind": "anchor_seek",
                                    "end_ns": time.monotonic_ns(),
                                    "anchor": anchor})
            if not scroll_ready and anchor == 0:
                terminal.send("\x1b[<65;40;10M" * 8)
                terminal.drain(.06)
                anchor = terminal.top_anchor()
            if not scroll_ready and anchor is not None:
                terminal.send("\x1b[<64;40;10M" * 5)
                terminal.drain(0.15)
                anchor = terminal.top_anchor()
                scroll_ready = anchor is not None and 3 < anchor < 140
                preparation.append(
                    {
                        "kind": "anchor_detach",
                        "end_ns": time.monotonic_ns(),
                        "anchor": anchor,
                    }
                )
            if scroll_ready:
                before = terminal.top_anchor()
                if before is None:
                    scroll_ready = False
                else:
                    up = index % 2 == 0
                    sample = {
                        "kind": "wheel",
                        "phase": provider.phase,
                        "index": index,
                        "before": before,
                        "direction": "up" if up else "down",
                    }
                    try:
                        sample.update(terminal.measure(
                            b"\x1b[<64;40;10M" if up else b"\x1b[<65;40;10M",
                            lambda: terminal.top_anchor()
                            == before + (-3 if up else 3),
                            "稳定源锚点滚动", timeout=.35,
                        ))
                        sample["after"] = terminal.top_anchor()
                        result["samples"].append(sample)
                    except TimeoutError as error:
                        preparation.append({"kind": "anchor_invalidated",
                                            "phase": provider.phase,
                                            "before": before,
                                            "after": terminal.top_anchor(),
                                            **error.measurement})
                        scroll_ready = False
            index += 1
        if not provider.done:
            raise TimeoutError("工具循环/最终输出尚未完成")
        terminal.drain(0.3)
        executions = list((root / "ui").glob("exec-*"))
        result.update(
            tool_calls=len(provider.calls),
            tool_receipts=len(provider.receipts),
            real_executions=len(executions),
            final_completed=provider.done,
            final_idle=terminal.sidebar_idle(),
            duration_s=time.monotonic() - began,
        )
        assert result["tool_calls"] == result["tool_receipts"] == 12
        assert result["real_executions"] == 12 and result["final_idle"]
        # 正式探针结束后才移动到尾部，不改变基线的测量过程和负载。
        marker = "FINAL_SYNTHETIC_COMPLETE"
        assert "".join(load["final_chunks"]).count(marker) == 1
        result["final_ui_rendered"] = terminal.verify_final(marker)
        result["statistics"] = {
            phase: {
                kind: summary(
                    [
                        sample["latency_ms"]
                        for sample in result["samples"]
                        if sample["phase"] == phase and sample["kind"] == kind
                    ]
                )
                for kind in ("input", "wheel")
            }
            for phase in ("tools", "final")
        }
        result["status"] = "pass"
    except Exception as error:
        result.update(
            status="fail", error_type=type(error).__name__, error=str(error),
        )
    finally:
        if terminal:
            result["finish"] = terminal.finish()
        provider.close()
        (root / "preparation.json").write_text(
            json.dumps(preparation, indent=2),
        )
        (root / "results.json").write_text(json.dumps(result, indent=2))
    print(
        json.dumps(
            {
                key: value
                for key, value in result.items()
                if key not in ("samples", "finish", "binary")
            }
        ),
        flush=True,
    )
    return result


def main():
    """冻结负载及二进制摘要，顺序运行指定的隔离模式。"""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--workload", type=Path)
    parser.add_argument("--seed", type=int)
    parser.add_argument("--modes", default="persistent,memory")
    args = parser.parse_args()
    args.output.mkdir(exist_ok=False)
    load = (
        json.loads(args.workload.read_text())
        if args.workload
        else workload(
            args.seed if args.seed is not None else secrets.randbits(64),
        )
    )
    payload = json.dumps(load, ensure_ascii=False, indent=2).encode()
    (args.output / "workload.json").write_bytes(payload)
    (args.output / "manifest.json").write_text(
        json.dumps(
            {
                "date": "2026-12-05",
                "seed": load["seed"],
                "workload_sha256": hashlib.sha256(payload).hexdigest(),
                "binary_sha256": hashlib.sha256(
                    args.binary.read_bytes(),
                ).hexdigest(),
            },
            indent=2,
        )
    )
    for mode in args.modes.split(","):
        result = run(
            args.binary.resolve(), args.output / mode, load, mode == "memory",
        )
        if result["status"] != "pass":
            sys.exit(1)


if __name__ == "__main__":
    main()
