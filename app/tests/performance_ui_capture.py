"""隔离PTY采样；所有可见终点由同一VT捕获循环生成。"""

import fcntl
from contextlib import ExitStack
import json
import os
from pathlib import Path
import pty
import select
import signal
import struct
import subprocess
import termios
import time
import uuid
import re
import hashlib

import pyte


def process_metrics(pid):
    """解析含空格comm的Linux stat，保留原始CPU tick单位。"""
    try:
        text = Path(f"/proc/{pid}/stat").read_text()
        fields = text[text.rfind(")") + 2 :].split()
        return {
            "cpu_ticks": int(fields[11]) + int(fields[12]),
            "rss_bytes": int(fields[21]) * os.sysconf("SC_PAGE_SIZE"),
            "clock_ticks_per_second": os.sysconf("SC_CLK_TCK"),
        }
    except FileNotFoundError:
        return {"unavailable": "process_exited"}


def verify_frozen_binary(binary):
    binary = Path(binary).resolve()
    actual = hashlib.sha256(binary.read_bytes()).hexdigest()
    proof = binary.parent.parent / "package-frozen-proof.json"
    expected = None
    if proof.exists():
        expected = json.loads(proof.read_text())["files"][binary.name]["sha256"]
        if actual != expected:
            raise RuntimeError("frozen install SHA256 mismatch")
    return {"binary": str(binary), "sha256": actual, "expected_sha256": expected,
            "verified_against_package": expected is not None,
            "checked_monotonic_ns": time.monotonic_ns()}


class JournalObserver:
    """Incremental complete JSONL snapshots with ID-keyed collections.

    Each record replaces the snapshot, preserving deletions and old runs.
    Pending bytes are decoded only once a complete UTF-8 line arrives.

run-controller/src/journal.rs appends, trims torn tails during recovery, and
    atomically replaces checkpoints. Head/tail anchors also detect known
    edge rewrites. Arbitrary same-inode middle rewrites with unchanged
    anchors exceed this contract and cannot be fully detected in O(delta).
    """

    def __init__(self, path):
        self.path = Path(path)
        self.bytes_read = 0
        self.records_parsed = 0
        self.reset()

    def reset(self):
        self.identity = None
        self.offset = 0
        self.pending = b""
        self.anchor = b""
        self.head = b""
        self.latest = {}
        self.record_count = 0
        self.failure = None

    def snapshot(self):
        if self.failure is not None:
            raise self.failure
        try:
            with self.path.open("rb") as stream:
                self.read_appended(stream)
        except FileNotFoundError:
            self.reset()
        except (ValueError, UnicodeError) as error:
            self.failure = error
            raise
        return self.latest

    def read_appended(self, stream):
        stat = os.fstat(stream.fileno())
        identity = (stat.st_dev, stat.st_ino)
        stream.seek(0)
        head_changed = self.read(stream, len(self.head)) != self.head
        stream.seek(max(0, self.offset - len(self.anchor)))
        changed = self.read(stream, len(self.anchor)) != self.anchor
        if (identity != self.identity or stat.st_size < self.offset
                or head_changed or changed):
            self.reset()
        self.identity = identity
        stream.seek(self.offset)
        while chunk := self.read(stream, 65536):
            self.offset += len(chunk)
            self.anchor = (self.anchor + chunk)[-128:]
            self.head = (self.head + chunk)[:128]
            self.consume(chunk)

    def read(self, stream, size):
        data = stream.read(size)
        self.bytes_read += len(data)
        return data

    def consume(self, chunk):
        lines = (self.pending + chunk).split(b"\n")
        self.pending = lines.pop()
        for raw in lines:
            try:
                record = json.loads(raw.decode("utf-8"))
            except (ValueError, UnicodeError) as error:
                raise ValueError(
                    f"invalid Journal record {self.record_count + 1} "
                    f"in {self.path}: {type(error).__name__}"
                ) from error
            if not isinstance(record, dict):
                raise ValueError("Journal snapshot must be a JSON object")
            self.latest = record
            self.record_count += 1
            self.records_parsed += 1


def vt_lines(screen):
    """按捕获器原始单元格口径读取，保留宽字符的空续格语义。"""
    return [
        "".join(screen.buffer[y][x].data for x in range(screen.columns))
        for y in range(screen.lines)
    ]


def input_region(screen, agents):
    """按表头、预算和身份页脚解析短 ASCII 单行夹具草稿。"""
    lines = vt_lines(screen)
    tab = r"[●○] 输入 [1-9][0-9]*"
    headers = [
        (row, line) for row, line in enumerate(lines)
        if re.fullmatch(rf"\s*{tab}(?: +{tab})* *", line)
    ]
    if len(headers) > 1 or (not headers and len(agents) != 1):
        raise AssertionError("clear prerequisite: unique input header missing")
    header = None
    if headers:
        header, text = headers[0]
        selected = re.findall(r"● 输入 ([1-9][0-9]*)(?= |$)", text)
        if len(selected) != 1:
            raise AssertionError("clear prerequisite: selected editor ambiguous")
        editor_id = selected[0]
    else:
        editor_id = next(iter(agents))
    agent = agents.get(editor_id)
    if agent is None:
        raise AssertionError(
            "clear prerequisite: editor absent from Journal"
        )
    footer = re.fullmatch(
        rf"\s*\[([^\]]+)\] {re.escape(agent['name'])} +"
        rf"{re.escape(agent['model'])} · thinking .*",
        lines[-1],
    )
    if footer is None:
        raise AssertionError(
            "clear prerequisite: editor footer identity mismatch"
        )
    mode = footer.group(1)
    if mode != "edit":
        raise AssertionError("clear prerequisite: editor mode is not edit")
    separator = None
    status = None
    identity_source = "selected_input_tab"
    if header is None:
        separator, status = single_input_boundary(lines, screen.columns, agent)
        draft_start = status + 1
        identity_source = "single_agent_footer"
    else:
        draft_start = header + 1
    budgets = [
        row for row in range(draft_start, len(lines))
        if re.search(r"(?:^|\s)缓存 (?:—|[0-9])", lines[row])
    ]
    if len(budgets) != 1 or budgets[0] <= draft_start:
        raise AssertionError(
            "clear prerequisite: unique budget boundary missing"
        )
    budget = budgets[0]
    rows = lines[draft_start:budget]
    if any(line.strip() for line in rows[1:]):
        raise AssertionError("clear prerequisite: multiline editor draft")
    draft = rows[0].rstrip(" ")
    cursor = screen.cursor
    if cursor.y != draft_start:
        raise AssertionError(
            "clear prerequisite: cursor outside single draft row"
        )
    # 光标覆盖尾随空格的长度；贴边内容无法证明完整可见。
    length = max(len(draft), cursor.x)
    draft = rows[0][:length]
    if length >= screen.columns - 1:
        raise AssertionError("clear prerequisite: draft may be truncated")
    if any(not 32 <= ord(char) <= 126 for char in draft):
        raise AssertionError(
            "clear prerequisite: draft is not printable ASCII"
        )
    return {
        "editor_id": editor_id,
        "mode": mode,
        "draft": draft,
        "layout": {
            "header_row": header,
            "identity_source": identity_source,
            "separator_row": separator,
            "status_row": status,
            "draft_start_row": draft_start,
            "draft_end_row_exclusive": budget,
            "budget_row": budget,
            "columns": screen.columns,
            "rows": screen.lines,
        },
    }


def single_input_boundary(lines, columns, agent):
    """单 Agent 隐藏 tabs 时，以全宽输入分隔线和真实状态行定位。"""
    separators = [
        row for row, line in enumerate(lines)
        if len(line) == columns and "┴" in line
        and re.fullmatch(r"[─┴]+", line)
    ]
    if len(separators) != 1 or separators[0] + 2 >= len(lines):
        raise AssertionError("clear prerequisite: unique input separator missing")
    separator = separators[0]
    model = re.escape(agent["model"])
    workspace = re.escape(agent.get("workspace", ""))
    name = re.escape(agent["name"])
    idle = rf"\s*{name} · {model} · {workspace}\s*"
    busy = (
        rf"\s*[\u2800-\u28ff]\s+生成中\s+(?:·\s*)?"
        rf"{model} · {workspace}\s*"
    )
    status = separator + 1
    if not agent.get("workspace") or not (
        re.fullmatch(idle, lines[status])
        or re.fullmatch(busy, lines[status])
    ):
        raise AssertionError("clear prerequisite: single editor status mismatch")
    return separator, status


class Capture:
    """持有单进程、VT、原始字节和单调时钟；退出始终回收进程组。"""

    def __init__(self, binary, root, config, *, debug=False, perf=False, prefix=(),
                 observe_metrics=True):
        self.resources = ExitStack()
        self.observe_metrics = observe_metrics
        try:
            self.initialize(binary, root, config, debug=debug,
                            perf=perf, prefix=prefix)
        except BaseException:
            self.resources.close()
            raise

    def initialize(self, binary, root, config, *, debug, perf, prefix):
        self.root = Path(root)
        self.root.mkdir(parents=True, exist_ok=False)
        self.binary_proof = verify_frozen_binary(binary)
        (self.root / "binary-check.json").write_text(json.dumps(self.binary_proof))
        for name in ("home", "config", "state", "cache", "tmp"):
            (self.root / name).mkdir()
        path = self.root / "config.json"
        path.write_text(json.dumps(config))
        self.journal = self.root / "journal.jsonl"
        self.log = self.root / "log/diagnostic.jsonl"
        self.master, self.slave = pty.openpty()
        self.resources.callback(os.close, self.master)
        self.resources.callback(os.close, self.slave)
        self.original = termios.tcgetattr(self.slave)
        self.screen = pyte.Screen(120, 35)
        self.stream = pyte.ByteStream(self.screen)
        self.set_size(120, 35)
        self.raw = self.resources.enter_context(
            (self.root / "terminal.raw").open("wb"))
        self.frames = self.resources.enter_context(
            (self.root / "frames.jsonl").open("w"))
        self.metrics = self.resources.enter_context(
            (self.root / "process.jsonl").open("w"))
        self.last_metrics_ns = 0
        self.first_frame_ns = None
        env = {
            "PATH": os.environ.get("PATH", os.defpath),
            "TERM": "xterm-256color",
            "COLORTERM": "truecolor",
            "HOME": str(self.root / "home"),
            "XDG_CONFIG_HOME": str(self.root / "config"),
            "XDG_STATE_HOME": str(self.root / "state"),
            "XDG_CACHE_HOME": str(self.root / "cache"),
            "TMPDIR": str(self.root / "tmp"),
            "PI_CODING_AGENT_DIR": str(self.root / "home/pi"),
        }
        if perf:
            env["MAGUMU_PERF"] = "1"
        self.command = [
            *prefix,
            str(binary),
            "--config",
            str(path),
            "--journal",
            str(self.journal),
            "--workspace",
            str(self.root),
            "--trust-project",
            "--log-dir",
            str(self.root / "log"),
            "--log-level",
            "debug" if debug else "info",
        ]
        self.start_ns = time.monotonic_ns()
        self.process = subprocess.Popen(
            self.command,
            stdin=self.slave,
            stdout=self.slave,
            stderr=self.slave,
            env=env,
            preexec_fn=self.child_setup,
        )
        self.popen_return_ns = time.monotonic_ns()
        self.raw_bytes = 0
        self.last_frame_ns = None

    @staticmethod
    def child_setup():
        os.setsid()
        fcntl.ioctl(0, termios.TIOCSCTTY, 0)

    def set_size(self, columns, rows):
        fcntl.ioctl(
            self.master, termios.TIOCSWINSZ, struct.pack("HHHH", rows, columns, 0, 0)
        )
        self.screen.resize(lines=rows, columns=columns)

    def visible(self):
        return "\n".join(vt_lines(self.screen))

    def pump(self, timeout=0.01):
        now = time.monotonic_ns()
        if self.observe_metrics and now - self.last_metrics_ns >= 250_000_000:
            self.metrics.write(json.dumps({"monotonic_ns": now,
                               **process_metrics(self.process.pid)}) + "\n")
            self.last_metrics_ns = now
        if not select.select([self.master], [], [], timeout)[0]:
            return None
        try:
            data = os.read(self.master, 65536)
        except OSError:
            return None
        if not data:
            return None
        self.raw.write(data)
        self.raw_bytes += len(data)
        self.stream.feed(data)
        stamp = time.monotonic_ns()
        self.last_frame_ns = stamp
        screen = self.visible()
        if self.first_frame_ns is None and screen.strip():
            self.first_frame_ns = stamp
        self.frames.write(
            json.dumps(
                {"monotonic_ns": stamp, "raw_end": self.raw_bytes, "screen": screen}
            )
            + "\n"
        )
        return stamp

    def until(self, predicate, label, timeout=10):
        start = time.monotonic_ns()
        deadline = start + int(timeout * 1e9)
        while time.monotonic_ns() < deadline:
            stamp = self.pump()
            if predicate():
                return stamp or time.monotonic_ns()
            if self.process.poll() is not None:
                error = ChildProcessError(f"process_exit:{self.process.returncode}:{label}")
                error.wait_details = {"start_ns": start, "deadline_ns": deadline}
                raise error
        (self.root / "failure.screen").write_text(self.visible())
        self.raw.flush()
        self.frames.flush()
        error = TimeoutError(label)
        error.wait_details = {"start_ns": start, "deadline_ns": deadline}
        raise error

    def measure(self, payload, predicate, label, timeout=5, action=None):
        # 先排空已有输出，防止旧帧成为新事件终点。
        while select.select([self.master], [], [], 0)[0]:
            if self.pump(0) is None:
                break
        start = time.monotonic_ns()
        result = {"start_ns": start,
                  "deadline_ns": start + int(timeout * 1e9)}
        try:
            if action:
                action()
            else:
                os.write(self.master, payload)
            while time.monotonic_ns() < result["deadline_ns"]:
                stamp = self.pump()
                if stamp is not None and predicate():
                    return {**result, "end_ns": stamp,
                            "latency_ms": (stamp - start) / 1e6}
                if self.process.poll() is not None:
                    raise ChildProcessError(f"process_exit:{label}")
            raise TimeoutError(label)
        except Exception as error:
            error.measurement = result
            raise

    def attempt(self, sink, scenario, index, operation, timeout=5):
        start = time.monotonic_ns()
        event = {"scenario": scenario, "index": index,
                 "start_ns": start, "deadline_ns": start + int(timeout * 1e9)}
        try:
            event.update(operation())
            event["status"] = "pass"
        except Exception as error:
            measured = getattr(error, "measurement", None)
            event.update(measured or getattr(error, "wait_details", {}))
            event.update(status="process_exit" if self.process.poll() is not None
                         else "timeout" if measured and isinstance(error, TimeoutError)
                         else "prerequisite_failed",
                         error_type=type(error).__name__, error=str(error))
            (self.root / "failure.screen").write_text(self.visible())
            self.raw.flush()
            self.frames.flush()
            sink(event)
            raise
        sink(event)
        return event

    def send(self, text):
        os.write(self.master, text.encode())

    def submit(self, text):
        self.send("\x1b[200~" + text + "\x1b[201~\r")

    def clear_input(self):
        """独立审计编辑准备动作，measure 继续发送原始采样按键。"""
        event = {
            "start_ns": time.monotonic_ns(),
            "editor_id": None,
            "draft_length": None,
            "mode": None,
            "layout": None,
            "sends": [],
        }
        try:
            self.clear_send(event, "focus", "\x17i", 2)
            self.until(
                lambda: re.match(
                    r"^\s*\[edit\] ", vt_lines(self.screen)[-1],
                ) is not None,
                "clear editor focus",
            )
            region = None

            def complete_editor_frame():
                nonlocal region
                try:
                    region = input_region(
                        self.screen, self.snapshot().get("agents", {}),
                    )
                    return True
                except AssertionError as error:
                    if "cursor outside single draft row" not in str(error):
                        raise
                    # VT分片可能停在绘制临时光标处，完整身份边界仍须满足。
                    return False

            self.until(complete_editor_frame, "clear stable editor frame")
            event.update(
                editor_id=region["editor_id"],
                draft_length=len(region["draft"]),
                mode=region["mode"],
                layout=region["layout"],
            )
            self.clear_region(event, region)
            event["status"] = "pass"
        except Exception as error:
            event.update(
                status="timeout" if isinstance(error, TimeoutError)
                else "prerequisite_failed",
                error_type=type(error).__name__,
                error=str(error),
                wait_details=getattr(error, "wait_details", None),
            )
            raise
        finally:
            event["completed_ns"] = time.monotonic_ns()
            event["key_count"] = sum(s["key_count"] for s in event["sends"])
            with (self.root / "clear-input.jsonl").open("a") as output:
                output.write(json.dumps(event, ensure_ascii=False) + "\n")

    def clear_send(self, event, stage, payload, key_count):
        """记录准备动作发送时刻及逻辑按键数，粘贴计一次动作。"""
        event["sends"].append({
            "stage": stage,
            "sent_ns": time.monotonic_ns(),
            "key_count": key_count,
            "byte_count": len(payload.encode()),
        })
        self.send(payload)

    def clear_region(self, event, region):
        """准确删除草稿，以一次粘贴的完整编辑区内容确认清空。"""
        fence = "C" + uuid.uuid4().hex[:8]
        length = len(region["draft"])
        self.clear_send(
            event, "draft_delete_and_fence",
            "\x1b[H" + "\x1b[3~" * length
            + "\x1b[200~" + fence + "\x1b[201~",
            length + 2,
        )
        self.until(lambda: self.clear_matches(region, fence), "clear fence")
        event["fence_observed_ns"] = time.monotonic_ns()
        self.clear_send(
            event, "fence_delete", "\x1b[H" + "\x1b[3~" * len(fence),
            len(fence) + 1,
        )
        self.until(
            lambda: self.clear_matches(region, ""), "clear fence removed",
        )
        event["empty_observed_ns"] = time.monotonic_ns()

    def clear_matches(self, original, expected):
        """核对同一输入身份和布局，再比较完整单行草稿。"""
        try:
            current = input_region(
                self.screen, self.snapshot().get("agents", {}),
            )
        except AssertionError as error:
            if "cursor outside single draft row" in str(error):
                return False
            raise
        if current["editor_id"] != original["editor_id"]:
            raise AssertionError("clear prerequisite: editor identity changed")
        if current["layout"] != original["layout"]:
            raise AssertionError("clear prerequisite: editor layout changed")
        return current["draft"] == expected

    def snapshot(self):
        if not hasattr(self, "journal_observer"):
            self.journal_observer = JournalObserver(self.journal)
        return self.journal_observer.snapshot()

    def stages(self):
        if not self.log.exists():
            return []
        result = []
        for line in self.log.read_text().splitlines():
            try:
                event = json.loads(line)
            except json.JSONDecodeError:
                continue
            fields = event.get("fields", event)
            if fields.get("event") == "tui_startup_stage":
                result.append(fields)
        return result

    def finish(self):
        try:
            if self.process.poll() is None:
                try:
                    self.send("\x04")
                except OSError:
                    pass
                deadline = time.monotonic() + 10
                while self.process.poll() is None and time.monotonic() < deadline:
                    self.pump()
            cleanup = cleanup_group(self.process.pid)
            cleanup["session_groups"] = cleanup_session(self.process.pid)
            self.process.wait(timeout=3)
            return {
                "command": self.command,
                "exitcode": self.process.returncode,
                "termios_restored": termios.tcgetattr(self.slave) == self.original,
                "stages_cumulative_ms": self.stages(),
                "group_cleanup": cleanup,
                "binary_proof": self.binary_proof,
            }
        finally:
            try:
                (self.root / "final.screen").write_text(self.visible())
            finally:
                try:
                    cleanup_session(self.process.pid)
                finally:
                    self.resources.close()


def group_members(pgid):
    result = []
    for path in Path("/proc").glob("[0-9]*/stat"):
        try:
            text = path.read_text()
            fields = text[text.rfind(")") + 2:].split()
            if int(fields[2]) == pgid:
                result.append({"pid": int(path.parent.name), "state": fields[0]})
        except (OSError, ValueError, IndexError):
            continue
    return result


def cleanup_session(session):
    groups = {session}
    for path in Path("/proc").glob("[0-9]*/stat"):
        try:
            text = path.read_text()
            fields = text[text.rfind(")") + 2:].split()
            if int(fields[3]) == session:
                groups.add(int(fields[2]))
        except (OSError, ValueError, IndexError):
            continue
    return {str(group): cleanup_group(group) for group in groups}


def find_host_child(parent, binary):
    """只沿所拥有的perf子树匹配exe，排除包装进程PID。"""
    pending = [parent]
    seen = set()
    expected = Path(binary).resolve()
    while pending:
        pid = pending.pop()
        if pid in seen:
            continue
        seen.add(pid)
        if pid != parent:
            try:
                if Path(f"/proc/{pid}/exe").resolve() == expected:
                    return pid
            except OSError:
                pass
        try:
            children = Path(f"/proc/{pid}/task/{pid}/children").read_text()
            pending.extend(int(child) for child in children.split())
        except (OSError, ValueError):
            continue
    return None


def cleanup_group(pgid):
    before = group_members(pgid)
    signals = []
    for sig in (signal.SIGTERM, signal.SIGKILL):
        if not any(p["state"] != "Z" for p in group_members(pgid)):
            break
        try:
            os.killpg(pgid, sig)
            signals.append(sig.name)
        except ProcessLookupError:
            break
        deadline = time.monotonic() + 0.3
        while time.monotonic() < deadline:
            if not any(p["state"] != "Z" for p in group_members(pgid)):
                break
            time.sleep(0.01)
    return {"before": before, "signals": signals,
            "forced_kill": "SIGKILL" in signals,
            "remaining": group_members(pgid)}


class PerfSample:
    """附着真实宿主PID；15秒有界采样，场景结束时收尾。"""

    def __init__(self, pid, root, kind="record"):
        self.root, self.kind = Path(root), kind
        self.data = self.root / ("perf.data" if kind == "record" else "perf-stat.csv")
        if kind == "record":
            options = ["-F", "99", "-e", "cycles:u", "-g", "--call-graph", "dwarf"]
        else:
            options = ["-x,", "-e", "task-clock,cycles,instructions"]
        self.command = ["perf", kind, *options, "-o", str(self.data),
                        "-p", str(pid), "--", "sleep", "15"]
        self.result = {"scenario": "perf_" + kind, "status": "blocked",
                       "host_pid": pid, "command": self.command,
                       "maximum_seconds": 15, "exitcode": None,
                       "symbol_limit": "debug无符号可能导致unknown或缺失调用栈"}
        self.process = None
        self.stderr = (self.root / f"perf-{kind}.stderr").open("w+")
        try:
            self.process = subprocess.Popen(self.command, stdout=self.stderr,
                                            stderr=self.stderr, start_new_session=True)
        except OSError as error:
            self.result.update(error_type=type(error).__name__, error=str(error))

    def finish(self):
        try:
            if self.process is not None:
                if self.process.poll() is None:
                    try:
                        os.killpg(self.process.pid, signal.SIGINT)
                    except ProcessLookupError:
                        pass
                try:
                    self.result["exitcode"] = self.process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    cleanup_group(self.process.pid)
                    self.result["exitcode"] = self.process.wait(timeout=3)
                cleanup_group(self.process.pid)
            self.stderr.flush()
            self.stderr.seek(0)
            diagnostics = self.stderr.read()
            if self.result["exitcode"] == 0 and self.data.exists():
                if self.kind == "record":
                    diagnostics += self.report()
                else:
                    self.result["status"] = "pass"
            self.result["permission_evidence"] = [line for line in diagnostics.splitlines()
                if re.search(r"denied|permission|not permitted|perf_event_paranoid",
                             line, re.I)]
            self.result["lost_sample_evidence"] = [line for line in diagnostics.splitlines()
                if re.search(r"lost|dropped", line, re.I)]
            if not self.result["lost_sample_evidence"]:
                self.result["lost_sample_note"] = "工具未提供丢样计数；丢样情况未知"
            (self.root / f"perf-{self.kind}.json").write_text(
                json.dumps(self.result, ensure_ascii=False, indent=2))
            return self.result
        finally:
            self.stderr.close()

    def report(self):
        command = ["perf", "report", "--stdio", "--header", "--no-children",
                   "--sort", "symbol", "-i", str(self.data)]
        self.result["report_command"] = command
        try:
            report = subprocess.run(command, capture_output=True, text=True, timeout=30)
            self.result["report_exitcode"] = report.returncode
            (self.root / "perf-report.txt").write_text(report.stdout)
            (self.root / "perf-report.stderr").write_text(report.stderr)
            symbols = [line for line in report.stdout.splitlines()
                       if re.match(r"\s*\d+(?:\.\d+)?%\s+", line)][:20]
            (self.root / "perf-top20.txt").write_text("\n".join(symbols) + "\n")
            self.result["top20_symbols"] = symbols
            if report.returncode == 0 and symbols:
                self.result["status"] = "pass"
            return report.stdout + report.stderr
        except (OSError, subprocess.TimeoutExpired) as error:
            self.result.update(report_exitcode=None, report_error=str(error))
            return str(error)
