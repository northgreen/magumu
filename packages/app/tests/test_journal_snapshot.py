"""2026 年只读 Journal 探针回归；数据库与旧夹具均在临时目录。"""

from contextlib import closing
import json
from pathlib import Path
import sqlite3
import tempfile
import unittest
from unittest.mock import patch

import journal_snapshot
from journal_snapshot import (
    durable_generation,
    read_legacy_fixture,
    read_snapshot,
)


MAX_U64 = 2**64 - 1
MAPS = (
    "agent_lifecycle",
    "retired_agents",
    "created_agents",
    "task_metadata",
    "internal_executions",
    "turns",
    "agent_thinking",
    "run_sessions",
    "subagents",
    "resources",
    "agents",
    "tasks",
    "interactions",
    "roles",
    "model_selections",
    "model_metadata",
)
LISTS = (
    "dedicated_roles",
    "supervisors",
    "interjections",
    "capability_grants",
    "mail",
    "tools",
    "notices",
    "catalog",
    "lua_tools",
)
COLLABORATION = ("routes", "tasks", "groups", "messages", "origins")
RECOVERY_LISTS = (
    "deleted_sources",
    "knowledge_publications",
    "sources",
    "operations",
    "restored",
    "compartments",
)


class EntityFixture:
    """独立小 schema 和显式行写入，避免调用生产写入或恢复逻辑。"""

    def __init__(self, source):
        self.connection = sqlite3.connect(source.with_suffix(".sqlite"))
        self.connection.executescript(
            "CREATE TABLE entity_head("
            "singleton INTEGER PRIMARY KEY,generation INTEGER,"
            "seq BLOB,next_id BLOB);"
            "CREATE TABLE entities("
            "namespace TEXT,owner TEXT,k TEXT,fingerprint BLOB,bytes INTEGER,"
            "PRIMARY KEY(namespace,owner,k));"
            "CREATE TABLE entity_chunks("
            "namespace TEXT,owner TEXT,k TEXT,ordinal INTEGER,body BLOB,"
            "PRIMARY KEY(namespace,owner,k,ordinal));"
        )
        self.head(5, MAX_U64, 7)

    def head(self, sequence, next_id, generation):
        self.connection.execute(
            "INSERT OR REPLACE INTO entity_head VALUES(1,?,?,?)",
            (generation, sequence.to_bytes(8, "big"), next_id.to_bytes(8, "big")),
        )

    def put(self, namespace, owner, key, value):
        data = json.dumps(value, ensure_ascii=False).encode("utf-8")
        identity = (namespace, owner, key)
        self.connection.execute(
            "DELETE FROM entity_chunks WHERE namespace=? AND owner=? AND k=?",
            identity,
        )
        self.connection.execute(
            "INSERT OR REPLACE INTO entities VALUES(?,?,?,?,?)",
            (*identity, b"fixture", len(data)),
        )
        # 逆序插入且按三字节切块，覆盖乱序落行和 UTF-8 跨块。
        for ordinal in reversed(range((len(data) + 2) // 3)):
            self.connection.execute(
                "INSERT INTO entity_chunks VALUES(?,?,?,?,?)",
                (*identity, ordinal, data[ordinal * 3 : (ordinal + 1) * 3]),
            )

    def scalars(self, namespace, owner, values):
        for key, value in values.items():
            self.put(namespace, owner, key, value)

    def vector(self, namespace, owner, values):
        for index in reversed(range(len(values))):
            self.put(namespace, owner, f"{index:020}", values[index])

    def session(self, owner, identity, materialized=False):
        self.put("sessions", "", owner, identity)
        self.scalars(
            "session",
            owner,
            {
                "context_tokens": 23,
                "context_revision": MAX_U64,
            },
        )
        self.put("recovery", owner, "materialized", materialized)


class JournalSnapshotTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory(prefix="journal-probe-2026-")
        self.addCleanup(directory.cleanup)
        # URI 元字符和 Unicode 路径须保持原目录与文件身份。
        self.source = Path(directory.name) / "历史 #?%.jsonl"
        self.fixture = EntityFixture(self.source)
        self.writer = self.fixture.connection
        self.addCleanup(self.writer.close)

    def read(self):
        self.writer.commit()
        return read_snapshot(self.source)

    def test_root_scalars_maps_u64_and_empty_collections(self):
        scalars = {
            "thinking": "high",
            "approval": {"auto": True},
            "default_model": None,
            "default_model_source": "runtime",
        }
        self.fixture.scalars("snapshot", "", scalars)
        for namespace in MAPS:
            key = (
                '角色 "汉😀"'
                if namespace
                in (
                    "roles",
                    "model_metadata",
                )
                else MAX_U64
            )
            value = {"id": MAX_U64, "nested": {"正文": ["Ω", None]}}
            self.fixture.put(namespace, "", json.dumps(key), value)
        snapshot = self.read()
        self.assertEqual(snapshot["sequence"], 5)
        self.assertEqual(snapshot["next_id"], MAX_U64)
        self.assertEqual(durable_generation(self.source), 7)
        for field, scalar_value in scalars.items():
            self.assertEqual(snapshot[field], scalar_value)
        for namespace in MAPS:
            key = (
                '角色 "汉😀"'
                if namespace
                in (
                    "roles",
                    "model_metadata",
                )
                else str(MAX_U64)
            )
            self.assertEqual(snapshot[namespace], {key: value})
        for field in (*LISTS, "components"):
            self.assertEqual(snapshot[field], [])
        self.assertEqual(snapshot["sessions"], {})
        self.assertEqual(snapshot["runs"], {})

    def test_root_and_collaboration_vectors_preserve_duplicate_order(self):
        values = ["第二😀", {"nested": [MAX_U64, "汉字"]}, "第二😀"]
        for namespace in LISTS:
            self.fixture.vector(namespace, "", values)
        for field in COLLABORATION:
            self.fixture.vector(f"collaboration.{field}", "", values)
        snapshot = self.read()
        for namespace in LISTS:
            self.assertEqual(snapshot[namespace], values)
        self.assertEqual(
            snapshot["collaboration"], {field: values for field in COLLABORATION}
        )

    def test_sessions_recovery_and_materialized_fields_keep_owners(self):
        owner, other = str(MAX_U64), "9"
        self.fixture.session(owner, MAX_U64, materialized=True)
        self.fixture.session(other, 123)
        message = {"role": "assistant", "content": "汉😀éΩ", "id": MAX_U64}
        self.fixture.vector("session.messages", owner, [message, message])
        self.fixture.vector("session.summaries", owner, [{"text": "摘要"}])
        recovery = {
            "tool_selection": {"tools": ["甲", "甲"]},
            "materialization_epoch": MAX_U64,
            "project": {"id": "工作树"},
            "next_message": MAX_U64,
            "next_operation": 10,
            "revision": 14,
            "stats": {"raw_tokens": 30},
            "historian_generation": 42,
        }
        self.fixture.scalars("recovery", owner, recovery)
        for field in RECOVERY_LISTS:
            self.fixture.vector(f"recovery.{field}", owner, [message, message])
        materialized = self.materialized(owner, message)
        snapshot = self.read()
        session = snapshot["sessions"][owner]
        self.assertEqual(session["id"], MAX_U64)
        self.assertEqual(session["context_tokens"], 23)
        self.assertEqual(session["context_revision"], MAX_U64)
        self.assertEqual(session["messages"], [message, message])
        self.assertEqual(session["summaries"], [{"text": "摘要"}])
        expected = dict(recovery, materialized=materialized)
        expected.update({field: [message, message] for field in RECOVERY_LISTS})
        self.assertEqual(session["recovery"], expected)
        self.assertEqual(snapshot["sessions"][other]["id"], 123)
        self.assertIsNone(snapshot["sessions"][other]["recovery"]["materialized"])
        self.assertEqual(snapshot["sessions"][other]["messages"], [])

    def materialized(self, owner, message):
        scalars = {
            "format_version": 3,
            "system": message,
            "epoch": MAX_U64,
            "model": "本地/模型",
            "project": "project",
            "system_digest": 1,
            "tools_digest": 2,
            "selection_digest": 3,
            "budget": 4096,
            "source_count": 4,
            "source_digest": MAX_U64,
            "visibility_digest": 5,
            "summaries_digest": 6,
            "summaries_count": 7,
            "compartments_count": 8,
            "baseline_summaries_count": 9,
            "baseline_compartments_count": 10,
            "m0": "基线😀",
            "m1": "增量Ω",
            "last_used_ms": MAX_U64,
            "folded_tokens": 11,
            "reason": "Reused",
        }
        self.fixture.scalars("materialized", owner, scalars)
        for field in ("entries", "runtime"):
            self.fixture.vector(f"materialized.{field}", owner, [message] * 2)
        return dict(scalars, entries=[message] * 2, runtime=[message] * 2)

    def test_run_scalars_tools_requests_and_membership(self):
        owner = str(MAX_U64)
        self.fixture.put("runs", "", owner, MAX_U64)
        fields = {
            "id": MAX_U64,
            "agent": MAX_U64 - 1,
            "task": 8,
            "subject": {"ConversationTurn": 8},
            "lease": MAX_U64,
            "state": "Running",
            "prompt": "请求😀",
            "text": "部分正文",
            "error": None,
            "steps": 2,
            "input_tokens": MAX_U64,
            "output_tokens": 19,
        }
        self.fixture.scalars("run", owner, fields)
        tools = [{"name": "fs.read", "schema": {"nested": ["汉字"]}}] * 2
        requests = [{"model": "本地/模型", "input_tokens": MAX_U64}] * 2
        self.fixture.vector("run.tools", owner, tools)
        self.fixture.vector("run.requests", owner, requests)
        self.assertEqual(
            self.read()["runs"], {owner: dict(fields, tools=tools, requests=requests)}
        )
        self.fixture.put("runs", "", owner, 7)
        with self.assertRaisesRegex(ValueError, "成员身份"):
            self.read()

    def test_readonly_uri_preserves_files_pragmas_and_sqlite_error(self):
        self.writer.commit()
        database = self.source.with_suffix(".sqlite")
        original = database.read_bytes()
        traces = []
        connect = journal_snapshot._connect

        def traced(source):
            connection = connect(source)
            connection.set_trace_callback(traces.append)
            return connection

        with patch("journal_snapshot._connect", side_effect=traced):
            self.assertEqual(read_snapshot(self.source)["sequence"], 5)
            self.assertEqual(durable_generation(self.source), 7)
        self.assertEqual(database.read_bytes(), original)
        self.assertFalse(self.source.exists())
        self.assertEqual(traces.count("BEGIN"), 2)
        self.assertFalse(any("PRAGMA" in sql.upper() for sql in traces))
        with closing(connect(self.source)) as reader:
            with self.assertRaises(sqlite3.OperationalError) as caught:
                reader.execute("DELETE FROM entities")
        self.assertEqual(caught.exception.sqlite_errorcode, sqlite3.SQLITE_READONLY)
        self.assertEqual(database.read_bytes(), original)

    def test_snapshot_transaction_keeps_head_and_entities_at_same_version(self):
        self.writer.commit()
        self.writer.execute("PRAGMA journal_mode=WAL")
        self.fixture.put("agents", "", "1", {"name": "旧版本"})
        self.writer.commit()
        entities = journal_snapshot._entities

        def concurrent_commit(connection):
            self.fixture.head(6, MAX_U64 - 1, 8)
            self.fixture.put("agents", "", "1", {"name": "新版本"})
            self.writer.commit()
            return entities(connection)

        with patch("journal_snapshot._entities", side_effect=concurrent_commit):
            old = read_snapshot(self.source)
        new = read_snapshot(self.source)
        self.assertEqual((old["sequence"], old["next_id"]), (5, MAX_U64))
        self.assertEqual(old["agents"], {"1": {"name": "旧版本"}})
        self.assertEqual((new["sequence"], new["next_id"]), (6, MAX_U64 - 1))
        self.assertEqual(new["agents"], {"1": {"name": "新版本"}})
        self.assertEqual(durable_generation(self.source), 8)

    def test_missing_database_preserves_error_and_requires_legacy_opt_in(self):
        source = self.source.with_name("legacy.jsonl")
        source.write_bytes(b'{"sequence":8}\n{"sequence":')
        with self.assertRaises(sqlite3.OperationalError) as caught:
            read_snapshot(source)
        self.assertEqual(caught.exception.sqlite_errorcode, sqlite3.SQLITE_CANTOPEN)
        with self.assertRaises(sqlite3.OperationalError):
            durable_generation(source)
        self.assertFalse(source.with_suffix(".sqlite").exists())
        self.assertEqual(read_legacy_fixture(source), {"sequence": 8})
        source.write_bytes(b'{"sequence":8}\n{broken}\n')
        with self.assertRaises(json.JSONDecodeError):
            read_legacy_fixture(source)
        source.write_bytes(b"[]\n")
        with self.assertRaisesRegex(ValueError, "JSON 对象"):
            read_legacy_fixture(source)

    def test_malformed_head_and_incomplete_lists_fail_explicitly(self):
        self.writer.execute("UPDATE entity_head SET seq=?", (b"short",))
        with self.assertRaisesRegex(ValueError, "8 字节"):
            self.read()
        self.fixture.head(5, MAX_U64, 7)
        self.fixture.put("notices", "", f"{1:020}", "缺少首项")
        with self.assertRaisesRegex(ValueError, "列表序号"):
            self.read()
        self.writer.execute("DELETE FROM entity_head")
        self.writer.commit()
        for read in (read_snapshot, durable_generation):
            with self.assertRaisesRegex(ValueError, "缺少持久实体根"):
                read(self.source)

    def test_missing_entity_chunks_fail_explicitly(self):
        self.fixture.put("agents", "", "1", {"name": "汉😀"})
        self.writer.execute("DELETE FROM entity_chunks WHERE ordinal=0")
        with self.assertRaisesRegex(ValueError, "分片顺序"):
            self.read()
        self.writer.execute("DELETE FROM entity_chunks")
        with self.assertRaisesRegex(ValueError, "分片顺序"):
            self.read()

    def test_sqlite_schema_errors_keep_original_type(self):
        self.writer.execute("DROP TABLE entities")
        self.writer.commit()
        with self.assertRaises(sqlite3.OperationalError) as caught:
            read_snapshot(self.source)
        self.assertEqual(caught.exception.sqlite_errorcode, sqlite3.SQLITE_ERROR)
        self.assertIn("no such table: entities", str(caught.exception))


if __name__ == "__main__":
    unittest.main()
