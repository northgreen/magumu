"""关联真实工具与日志观测，区分注入等待及宿主间隔。"""

import copy
import json
import tempfile
from pathlib import Path
from types import SimpleNamespace

from performance_prefix import compare_requests, distribution


def milliseconds(end, start):
    return (end - start) / 1_000_000


def correlate(records, snapshot):
    tools = snapshot.get("tools", [])
    for record in records:
        matches = [
            tool
            for tool in tools
            if tool["id"] == record.get("emitted_call_id")
            and tool["run"] == record.get("run")
        ]
        if matches:
            record["run"] = matches[0]["run"]
            record["agent"] = matches[0]["agent"]
        run = snapshot.get("runs", {}).get(str(record.get("run")), {})
        record["host_model_request_candidates"] = [
            index
            for index, request in enumerate(run.get("requests", []))
            if request.get("model", "").endswith(
                "/" + record["json"].get("model", "")
            )
        ]
        record["correlation_method"] = (
            "agent/session from pre-submit journal; run from new journal run; "
            "emitted call joined by tools[].id+run; "
            "provider request id is local capture ordinal, "
            "host request index unknown; candidate indexes retained"
        )
        record["host_request_index"] = None
        record["tool"] = matches[0].get("name") if matches else None
        record["host_tool_record"] = matches[0] if matches else None


def prefix_rows(records):
    previous = {}
    rows = []
    summary_epoch = {}
    for current in records:
        session = current.get("session")
        if session is None:
            continue
        if current["purpose"] in {"summary", "historian"}:
            summary_epoch[session] = summary_epoch.get(session, 0) + 1
        key = (session, current["json"].get("model"), current["purpose"])
        epoch = summary_epoch.get(session, 0)
        if key in previous:
            before, previous_epoch = previous[key]
            rows.append(
                {
                    "previous_id": before["id"],
                    "current_id": current["id"],
                    "session": session,
                    "model": key[1],
                    "purpose": key[2],
                    "warmup": current.get("warmup", False),
                    "summary_boundary": epoch != previous_epoch,
                    "summary_phase": "after" if epoch else "before",
                    **compare_requests(before, current),
                }
            )
        previous[key] = current, epoch
    return rows


def text_values(value):
    if isinstance(value, str):
        return [value]
    if isinstance(value, dict):
        return [text for item in value.values() for text in text_values(item)]
    if isinstance(value, list):
        return [text for item in value for text in text_values(item)]
    return []


def input_text(record):
    body = record["json"]
    return "\n".join(text_values(body.get("input", body.get("messages", []))))


def exact_output_returned(record, call_id, stdout, journal_tool=None):
    body = record["json"]
    items = body.get("messages", body.get("input", []))
    for item in items:
        if not isinstance(item, dict):
            continue
        if item.get("role") == "tool" and item.get("tool_call_id") == call_id:
            return returned_output_matches(
                record, item.get("content"), call_id, stdout, journal_tool
            )
        if (
            item.get("type") == "function_call_output"
            and item.get("call_id") == call_id
        ):
            return returned_output_matches(
                record, item.get("output"), call_id, stdout, journal_tool
            )
    return False


def returned_output_matches(
    record, content, call_id, stdout, journal_tool=None
):
    for text in text_values(content):
        if stdout in text:
            return True
        try:
            projected = json.loads(text[text.index("{") :])
        except (ValueError, json.JSONDecodeError):
            continue
        artifact = projected.get("artifact", {})
        preview = projected.get("preview")
        if (
            not projected.get("truncated")
            or artifact.get("call") != call_id
            or not isinstance(preview, str)
        ):
            continue
        sources = record.get("publication_snapshot", {}).get(
            "source_messages", []
        )
        if (
            journal_tool
            and journal_tool.get("id") == call_id
            and journal_tool.get("run") == artifact.get("run")
        ):
            full_result = json.dumps(
                {"ok": True, "result": journal_tool["output"]},
                ensure_ascii=False,
                sort_keys=True,
                separators=(",", ":"),
            )
            if full_result.startswith(preview) and any(
                source.get("call_id") == call_id
                and source.get("run") == artifact["run"]
                and source.get("content") == text[text.index("{") :]
                for source in sources
            ):
                return True
        if any(
            source.get("call_id") == call_id
            and source.get("run") == artifact.get("run")
            and source.get("content", "").startswith(preview)
            and stdout in source.get("content", "")
            for source in sources
        ):
            return True
    return False


def output_association(sent, following, records, call_id, stdout):
    if not following or not stdout:
        return {
            "status": "fail",
            "reason": "missing next request or actual stdout",
        }
    if following["purpose"] == "main":
        matched = exact_output_returned(
            following, call_id, stdout, sent.get("host_tool_record")
        )
        full_returned = stdout in input_text(following)
        return {
            "status": "pass" if matched else "fail",
            "kind": (
                "exact-call-id-and-stdout"
                if full_returned
                else "exact-call-id-artifact-and-journal-preview"
            ),
            "full_stdout_returned": full_returned,
            "request_id": following["id"],
        }
    source = input_text(following)
    projected_output_in_summary = any(
        message.get("call_id") == call_id
        and message.get("content", "") in source
        and returned_output_matches(
            following,
            message.get("content"),
            call_id,
            stdout,
            sent.get("host_tool_record"),
        )
        for message in following.get("publication_snapshot", {}).get(
            "source_messages", []
        )
    )
    marker = following.get("summary_text")
    resumed = next(
        (
            item
            for item in records
            if item["id"] > following["id"]
            and item.get("session") == sent.get("session")
            and item["purpose"] == "main"
        ),
        None,
    )
    if resumed and exact_output_returned(
        resumed, call_id, stdout, sent.get("host_tool_record")
    ):
        return {
            "status": "pass",
            "kind": "retained-tool-suffix-across-older-summary",
            "summary_request_id": following["id"],
            "resume_request_id": resumed["id"],
            "tool_result_returned_in_resume": True,
            "scope": (
                "summary covers an older closed prefix; "
                "exact current tool output remains in suffix; "
                "summary has independent gate"
            ),
        }
    publication = resumed.get("publication_snapshot", {}) if resumed else {}
    previous_revision = following.get("publication_snapshot", {}).get(
        "context_revision"
    )
    revision = publication.get("context_revision")
    published = marker and marker in json.dumps(publication, ensure_ascii=False)
    valid = (
        call_id in source
        and (stdout in source or projected_output_in_summary)
        and published
        and resumed is not None
        and marker in input_text(resumed)
        and isinstance(previous_revision, int)
        and isinstance(revision, int)
        and revision > previous_revision
    )
    return {
        "status": "pass" if valid else "fail",
        "kind": "summary-input-publication-resume",
        "summary_request_id": following["id"],
        "call_id_in_summary": call_id in source,
        "stdout_in_summary": stdout in source,
        "summary_published": bool(published),
        "exact_projected_output_in_summary": projected_output_in_summary,
        "before_revision": previous_revision,
        "published_revision": revision,
        "resume_request_id": resumed["id"] if resumed else None,
    }


def fs_read_timing(provider, call):
    sent = next(
        record
        for record in provider.records
        if record["id"] == call["request_id"]
    )
    following = next(
        (
            record
            for record in provider.records
            if record["id"] > sent["id"]
            and record.get("session") == sent.get("session")
            and record["purpose"] == "main"
        ),
        None,
    )
    expected = Path(call["path"]).read_text()
    tool = sent.get("host_tool_record") or {}
    text = (tool.get("output") or {}).get("text", "")
    returned = False
    if following:
        for item in following["json"].get(
            "input", following["json"].get("messages", [])
        ):
            if item.get("call_id", item.get("tool_call_id")) != call["call_id"]:
                continue
            content = item.get("output", item.get("content", ""))
            for value in text_values(content):
                try:
                    decoded = json.loads(value[value.index("{") :])
                except (ValueError, json.JSONDecodeError):
                    continue
                returned = any(text == value for value in text_values(decoded))
    valid = bool(
        text
        and expected == text
        and returned
        and tool.get("id") == call["call_id"]
        and tool.get("run") == sent.get("run")
        and tool.get("state") == "completed"
        and not tool.get("error")
    )
    row = {
        **call,
        "status": "pass" if valid else "fail",
        "warmup": sent.get("warmup", False),
        "emitted_response_flushed_ns": sent.get("response_flushed_ns"),
        "next_request_received_ns": (
            following["received_ns"] if following else None
        ),
        "expected_bytes": len(expected.encode()),
        "actual_output_text_bytes": len(text.encode()),
        "actual_tool": "fs.read",
        "injected_wait_ms": 0,
        "output_association": {
            "kind": "exact-fs-read-call-id-file-text-journal-and-wire",
            "exact_file_text": expected == text,
            "exact_text_returned": returned,
        },
        "observation_gaps": [
            "no fs.read internal syscall-start/end event; "
            "no child process/output-flush timestamp"
        ],
    }
    if following and sent.get("response_flushed_ns"):
        row["response_to_next_request_ms"] = milliseconds(
            following["received_ns"], sent["response_flushed_ns"]
        )
    return row


def tool_timings(provider):
    rows = []
    for call in provider.calls:
        if call.get("tool_kind") == "fs.read":
            rows.append(fs_read_timing(provider, call))
            continue
        path = Path(call["event"])
        if not path.exists():
            rows.append(
                {**call, "status": "fail", "error": "tool child event missing"}
            )
            continue
        event = json.loads(path.read_text())
        sent = next(
            record
            for record in provider.records
            if record["id"] == call["request_id"]
        )
        following = next(
            (
                record
                for record in provider.records
                if record["id"] > sent["id"]
                and record.get("session") == sent.get("session")
                and record["received_ns"] >= event["output_flushed_ns"]
            ),
            None,
        )
        journal_tool = sent.get("host_tool_record") or {}
        output = journal_tool.get("output") or {}
        stdout = output.get("stdout", "")
        payload_path = path.parent / "payload.txt"
        expected_stdout = (
            payload_path.read_text()[: event["output_bytes"]]
            if payload_path.exists()
            else None
        )
        association = output_association(
            sent, following, provider.records, call["call_id"], stdout
        )
        successful = (
            journal_tool.get("state") == "completed"
            and not journal_tool.get("error")
            and journal_tool.get("id") == call["call_id"]
            and journal_tool.get("run") == sent.get("run")
            and output.get("exit_code") == 0
            and stdout == expected_stdout
            and association["status"] == "pass"
        )
        row = {
            **call,
            **event,
            "warmup": sent.get("warmup", False),
            "status": "pass" if successful else "fail",
            "tool_id_visible_in_next_request": bool(
                following
                and call["call_id"] in following["observed_tool_call_ids"]
            ),
            "output_association": association,
            "emitted_response_flushed_ns": sent.get("response_flushed_ns"),
            "next_request_received_ns": (
                following["received_ns"] if following else None
            ),
        }
        row["injected_wait_ms"] = milliseconds(
            event["wait_end_ns"], event["wait_start_ns"]
        )
        row["child_output_write_ms"] = milliseconds(
            event["output_flushed_ns"], event["output_start_ns"]
        )
        if following:
            row["output_flush_to_next_request_ms"] = milliseconds(
                following["received_ns"], event["output_flushed_ns"]
            )
            row["response_to_child_start_ms"] = milliseconds(
                event["process_start_ns"], sent["response_flushed_ns"]
            )
            total = milliseconds(
                following["received_ns"], sent["response_flushed_ns"]
            )
            row["response_to_next_request_ms"] = total
            row["host_and_child_residual_ms"] = (
                total - row["injected_wait_ms"] - row["child_output_write_ms"]
            )
            row["residual_scope"] = (
                "includes host scheduling/validation, "
                "Python startup/file read, pipe drain and network; "
                "not pure host CPU"
            )
            row["next_request_id"] = following["id"]
        rows.append(row)
    return rows


def analysis_self_test():
    stdout, call_id = "actual-output-20261202", "call_1"
    sent = {"session": 7}
    direct = {
        "id": 2,
        "session": 7,
        "purpose": "main",
        "json": {
            "messages": [
                {
                    "role": "tool",
                    "tool_call_id": call_id,
                    "content": json.dumps({"stdout": stdout}),
                }
            ]
        },
    }
    assert (
        output_association(sent, direct, [direct], call_id, stdout)["status"]
        == "pass"
    )
    wrong_id = copy.deepcopy(direct)
    wrong_id["json"]["messages"][0]["tool_call_id"] = "wrong"
    assert (
        output_association(sent, wrong_id, [wrong_id], call_id, stdout)[
            "status"
        ]
        == "fail"
    )
    wrong_output = copy.deepcopy(direct)
    wrong_output["json"]["messages"][0]["content"] = "other-output"
    assert (
        output_association(sent, wrong_output, [wrong_output], call_id, stdout)[
            "status"
        ]
        == "fail"
    )
    responses = {
        **direct,
        "json": {
            "input": [
                {
                    "type": "function_call_output",
                    "call_id": call_id,
                    "output": stdout,
                }
            ]
        },
    }
    assert (
        output_association(sent, responses, [responses], call_id, stdout)[
            "status"
        ]
        == "pass"
    )
    summary = {
        "id": 2,
        "session": 7,
        "purpose": "summary",
        "summary_text": "SUMMARY_UNIQUE_2",
        "publication_snapshot": {"context_revision": 1},
        "json": {
            "input": [{"role": "user", "content": call_id + " " + stdout}]
        },
    }
    resume = {
        "id": 3,
        "session": 7,
        "purpose": "main",
        "publication_snapshot": {
            "context_revision": 2,
            "summaries": [{"text": "SUMMARY_UNIQUE_2"}],
        },
        "json": {"input": [{"role": "user", "content": "SUMMARY_UNIQUE_2"}]},
    }
    assert (
        output_association(sent, summary, [summary, resume], call_id, stdout)[
            "status"
        ]
        == "pass"
    )
    for broken in (
        {**resume, "publication_snapshot": {}},
        {**resume, "json": {"input": []}},
    ):
        assert (
            output_association(
                sent, summary, [summary, broken], call_id, stdout
            )["status"]
            == "fail"
        )
    assert (
        output_association(sent, summary, [summary], call_id, stdout)["status"]
        == "fail"
    )
    with tempfile.TemporaryDirectory(
        prefix="magumu-output-correlation-"
    ) as directory:
        root = Path(directory)
        (root / "payload.txt").write_text(stdout)
        event_path = root / "call.json"
        event_path.write_text(
            json.dumps(
                {
                    "output_bytes": len(stdout),
                    "process_start_ns": 2,
                    "wait_start_ns": 3,
                    "wait_end_ns": 4,
                    "output_start_ns": 5,
                    "output_flushed_ns": 6,
                }
            )
        )
        emitted = {
            "id": 1,
            "run": 9,
            "session": 7,
            "response_flushed_ns": 1,
            "host_tool_record": {
                "id": call_id,
                "run": 9,
                "state": "completed",
                "error": None,
                "output": {"stdout": stdout, "exit_code": 0},
            },
        }
        call = {"call_id": call_id, "request_id": 1, "event": str(event_path)}
        for record, expected in (
            (direct, "pass"),
            (wrong_id, "fail"),
            (wrong_output, "fail"),
        ):
            record.update(received_ns=7, observed_tool_call_ids=[call_id])
            fixture = SimpleNamespace(calls=[call], records=[emitted, record])
            assert tool_timings(fixture)[0]["status"] == expected
    summary_checks = summary_gate_self_test(summary, resume, call_id, stdout)
    return {
        "status": "pass",
        "checks": 11,
        "summary_gate": summary_checks,
        "scope": (
            "synthetic correlation unit tests; no agent runtime measurement"
        ),
    }


def summary_gate_self_test(summary, resume, call_id, stdout):
    source_message = {
        "role": "tool",
        "content": call_id + " " + stdout,
        "call_id": call_id,
        "run": 9,
    }
    checks = 0
    for purpose in ("summary", "historian"):
        current = copy.deepcopy(summary)
        current.update(purpose=purpose, received_ns=1, raw=b"summary-input")
        current["publication_snapshot"]["source_messages"] = [source_message]
        following = copy.deepcopy(resume)
        following["received_ns"] = 2
        assert validate_summary(current, following)["status"] == "pass"
        rows = summary_timings([current, following], [])
        assert summary_validation(rows)["status"] == "pass"
        checks += 2
        variants = [copy.deepcopy(following) for _ in range(3)]
        variants[0]["json"] = {
            "input": [
                {
                    "role": "user",
                    "content": "ordinary reply without summary marker",
                }
            ]
        }
        variants[1]["publication_snapshot"]["summaries"] = []
        variants[2]["publication_snapshot"]["context_revision"] = 1
        for broken in variants:
            rows = summary_timings([current, broken], [])
            gate = summary_validation(rows)
            assert gate["status"] == "fail" and gate["failed_request_ids"] == [
                2
            ]
            checks += 1
        no_source = copy.deepcopy(current)
        no_source["publication_snapshot"]["source_messages"] = []
        assert validate_summary(no_source, following)["status"] == "fail"
        assert validate_summary(current, None)["status"] == "fail"
        checks += 2
    return {
        "status": "pass",
        "checks": checks,
        "explicit_compress_missing_resume_marker": (
            "correctly rejected by independent scenario gate"
        ),
        "purposes": ["summary", "historian"],
    }


def summary_part_matches(part, record, publication):
    """自动摘要带来源包装，按原响应正文与正式来源区间精确匹配。"""
    marker = record.get("summary_text")
    if not isinstance(marker, str) or not marker:
        return False
    if record.get("purpose") == "historian":
        return part.get("text") == marker
    if record.get("purpose") != "summary":
        return False
    if part.get("generator") != "model-summary/v2" or part.get("level") != 1:
        return False
    for summary in publication.get("summaries", []):
        start, end = summary.get("start"), summary.get("end")
        if (
            type(start) is not int
            or type(end) is not int
            or not 0 <= start < end
        ):
            continue
        expected = (
            f"历史摘要；来源消息 [{start}, {end})，原文仍保留，"
            f"可通过 history.read 分页恢复\n{marker}\n"
        )
        captured = record.get("publication_snapshot", {})
        references = [
            item.get("reference")
            for item in captured.get("recovery", {}).get("sources", [])
        ]
        if (
            summary.get("active") is True
            and summary.get("generator") == "model-summary/v2"
            and summary.get("text") == part.get("text") == expected
            and summary.get("source_digest") == part.get("digest")
            and end <= len(references)
            and references[start:end] == part.get("sources")
        ):
            return True
    return False


def projected_summary_marker(current, following, records):
    publication = following.get("publication_snapshot", {}) if following else {}
    recovery = publication.get("recovery", {})
    marker = current.get("summary_text")
    if "compartments" not in recovery:
        # 旧合成数据仅保留单层路径。
        return (
            marker
            if publication.get("summaries") == [{"text": marker}]
            else None
        )
    compartments = recovery["compartments"]
    matches = [
        part
        for part in compartments
        if summary_part_matches(part, current, publication)
    ]
    if not marker or len(matches) != 1:
        return None

    def identity(part):
        sources = part.get("sources")
        fields = [
            part.get(key) for key in ("source_revision", "digest", "generation")
        ]
        if (
            not isinstance(sources, list)
            or not sources
            or any(type(value) is not int or value < 0 for value in fields)
            or any(
                source.get("session") != current.get("session")
                for source in sources
            )
        ):
            return None
        encoded = [json.dumps(source, sort_keys=True) for source in sources]
        if len(set(encoded)) != len(encoded):
            return None
        return (tuple(sorted(encoded)), *fields)

    group_id = identity(matches[0])
    if group_id is None:
        return None
    captured = current.get("publication_snapshot", {})
    if group_id[1] != captured.get("context_revision"):
        return None
    captured_sources = [
        item.get("reference")
        for item in captured.get("recovery", {}).get("sources", [])
    ]
    if any(source not in captured_sources for source in matches[0]["sources"]):
        return None
    group = [part for part in compartments if identity(part) == group_id]
    levels = [part.get("level") for part in group]
    if any(type(level) is not int for level in levels) or sorted(
        levels
    ) != list(range(1, len(group) + 1)):
        return None
    # 层身份只取正式元数据；响应文本逐层绑定同会话的真实记录。
    for part in group:
        owners = [
            record
            for record in records
            if summary_part_matches(part, record, publication)
            and record.get("purpose") in {"summary", "historian"}
            and record.get("session") == current.get("session")
            and record["id"] < following["id"]
        ]
        if len(owners) != 1:
            return None
    last = max(group, key=lambda part: part["level"])
    owner = next(
        record
        for record in records
        if summary_part_matches(last, record, publication)
        and record.get("session") == current.get("session")
        and record["id"] < following["id"]
    )
    return owner["summary_text"]


def validate_summary(current, following, records=None):
    source = input_text(current)
    captured = current.get("publication_snapshot", {})
    sources = [
        message
        for message in captured.get("source_messages", [])
        if message.get("role") != "system"
        and isinstance(message.get("content"), str)
        and len(message["content"]) >= 16
        and message["content"] in source
        and (not message.get("call_id") or message["call_id"] in source)
    ]
    marker = current.get("summary_text")
    publication = following.get("publication_snapshot", {}) if following else {}
    published_texts = text_values(
        publication.get("summaries", [])
    ) + text_values(publication.get("recovery", {}).get("compartments", []))
    expected_marker = projected_summary_marker(
        current, following, records or [current]
    )
    before, after = captured.get("context_revision"), publication.get(
        "context_revision"
    )
    checks = {
        "input_source_matches_journal": bool(sources),
        "response_marker_present": bool(marker),
        "corresponding_marker_published": bool(
            marker and any(marker in text for text in published_texts)
        ),
        "revision_advanced": isinstance(before, int)
        and isinstance(after, int)
        and after > before,
        "same_session_resume": bool(
            following and following.get("session") == current.get("session")
        ),
        "layer_group_resolved": bool(expected_marker),
        "resume_contains_corresponding_marker": bool(
            following
            and expected_marker
            and expected_marker in input_text(following)
        ),
    }
    return {
        "status": "pass" if all(checks.values()) else "fail",
        "checks": checks,
        "failed_checks": [
            name for name, passed in checks.items() if not passed
        ],
        "source_message_matches": [
            {
                "role": message.get("role"),
                "call_id": message.get("call_id"),
                "run": message.get("run"),
            }
            for message in sources
        ],
        "before_revision": before,
        "published_revision": after,
        "summary_request_id": current["id"],
        "resume_request_id": following["id"] if following else None,
    }


def summary_timings(records, commands):
    rows = []
    for current in records:
        if current["purpose"] not in {"summary", "historian"}:
            continue
        following = next(
            (
                record
                for record in records
                if record["id"] > current["id"]
                and record.get("session") == current.get("session")
                and record["purpose"] == "main"
            ),
            None,
        )
        command = next(
            (
                item
                for item in reversed(commands)
                if item["text"] == "/compress"
                and item["start_ns"] < current["received_ns"]
            ),
            None,
        )
        row = {
            "request_id": current["id"],
            "purpose": current["purpose"],
            "warmup": current.get("warmup", False),
            "summary_received_ns": current["received_ns"],
            "summary_response_flushed_ns": current.get("response_flushed_ns"),
            "input_bytes": len(current["raw"]),
            "resume_request_id": following["id"] if following else None,
            "resume_received_ns": (
                following["received_ns"] if following else None
            ),
            "validation": validate_summary(current, following, records),
        }
        row["status"] = row["validation"]["status"]
        if current.get("response_flushed_ns"):
            row["provider_injected_wait_ms"] = milliseconds(
                current["provider_wait_end_ns"],
                current["provider_wait_start_ns"],
            )
            row["summary_response_ms"] = milliseconds(
                current["response_flushed_ns"], current["received_ns"]
            )
        if following and current.get("response_flushed_ns"):
            row["response_to_resume_ms"] = milliseconds(
                following["received_ns"], current["response_flushed_ns"]
            )
            row["resume_scope"] = (
                "host publication/projection and scheduling; "
                "explicit command includes user-driver interval"
            )
        if current["purpose"] == "historian" and command:
            row["command_start_ns"] = command["start_ns"]
            row["command_to_summary_request_ms"] = milliseconds(
                current["received_ns"], command["start_ns"]
            )
        rows.append(row)
    return rows


def summary_validation(rows):
    failed = [row["request_id"] for row in rows if row["status"] != "pass"]
    sampled = [row for row in rows if not row["warmup"]]
    return {
        "status": "fail" if failed else "pass",
        "checked": len(rows),
        "sampled_checked": len(sampled),
        "failed_request_ids": failed,
        "scope": (
            "independent input-source/publication/revision/resume gate "
            "for every summary and historian request"
        ),
    }


def summarize(provider, commands):
    tools = tool_timings(provider)
    summaries = summary_timings(provider.records, commands)
    selected = [
        row for row in tools if row["status"] == "pass" and not row["warmup"]
    ]
    metrics = {
        key: distribution([row[key] for row in selected if key in row])
        for key in (
            "output_flush_to_next_request_ms",
            "response_to_child_start_ms",
            "response_to_next_request_ms",
            "injected_wait_ms",
            "child_output_write_ms",
            "host_and_child_residual_ms",
        )
    }
    for purpose in ("summary", "historian"):
        metrics[purpose + "_response_to_resume_ms"] = distribution(
            [
                row["response_to_resume_ms"]
                for row in summaries
                if row["purpose"] == purpose
                and not row["warmup"]
                and row["status"] == "pass"
                and "response_to_resume_ms" in row
            ]
        )
    return {
        "tools": tools,
        "summaries": summaries,
        "summary_validation": summary_validation(summaries),
        "prefix": prefix_rows(provider.records),
        "metrics": metrics,
    }
