"""2026 年 app 测试专用的持久 Snapshot 读取探针。

示例：read_snapshot(root / "journal.jsonl") 只读同目录 journal.sqlite。
本模块允许为断言组装完整 JSON 视图。生产消费者须使用受管分页接口，
禁止借用本模块加载完整历史。读取在单个只读事务内完成，SQLite 错误
保持原类型；旧 JSONL 迁移夹具须显式调用 read_legacy_fixture。
"""

from contextlib import closing
from itertools import groupby
import json
from pathlib import Path
import sqlite3


ROOT_MAPS = (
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
ROOT_LISTS = (
    "dedicated_roles",
    "supervisors",
    "interjections",
    "capability_grants",
    "mail",
    "tools",
    "notices",
    "catalog",
    "lua_tools",
    "components",
)
COLLABORATION_LISTS = ("routes", "tasks", "groups", "messages", "origins")
RECOVERY_LISTS = (
    "deleted_sources",
    "knowledge_publications",
    "sources",
    "operations",
    "restored",
    "compartments",
)


def _connect(source: Path) -> sqlite3.Connection:
    database = source.with_suffix(".sqlite").resolve()
    return sqlite3.connect(database.as_uri() + "?mode=ro", uri=True)


def _u64(value: bytes) -> int:
    if not isinstance(value, bytes) or len(value) != 8:
        raise ValueError("Journal 高水位须为 8 字节大端编码")
    return int.from_bytes(value, "big")


def _entities(connection: sqlite3.Connection) -> dict:
    rows = connection.execute(
        "SELECT e.namespace,e.owner,e.k,c.ordinal,c.body "
        "FROM entities e LEFT JOIN entity_chunks c "
        "ON (e.namespace,e.owner,e.k)=(c.namespace,c.owner,c.k) "
        "ORDER BY e.namespace,e.owner,e.k,c.ordinal"
    )
    entities = {}
    for identity, chunks in groupby(rows, key=lambda row: row[:3]):
        bodies = []
        for ordinal, row in enumerate(chunks):
            if row[3] != ordinal or row[4] is None:
                raise ValueError(f"Journal 实体分片顺序错误：{identity}")
            bodies.append(row[4])
        namespace, owner, key = identity
        values = entities.setdefault((namespace, owner), {})
        values[key] = json.loads(b"".join(bodies))
    return entities


def _list(entities: dict, namespace: str, owner: str = "") -> list:
    values = entities.get((namespace, owner), {})
    if list(values) != [f"{i:020}" for i in range(len(values))]:
        raise ValueError(f"Journal 列表序号须连续：{namespace}/{owner}")
    return list(values.values())


def _record(entities: dict, namespace: str, owner: str, lists: tuple) -> dict:
    record = dict(entities.get((namespace, owner), {}))
    for field in lists:
        record[field] = _list(entities, f"{namespace}.{field}", owner)
    return record


def _session(entities: dict, owner: str, identity: int) -> dict:
    session = _record(entities, "session", owner, ("messages", "summaries"))
    session["id"] = identity
    recovery = _record(entities, "recovery", owner, RECOVERY_LISTS)
    materialized = recovery["materialized"]
    if not isinstance(materialized, bool):
        raise ValueError("Journal materialized 成员标记须为布尔值")
    recovery["materialized"] = (
        _record(entities, "materialized", owner, ("entries", "runtime"))
        if materialized
        else None
    )
    session["recovery"] = recovery
    return session


def _run(entities: dict, owner: str, identity: int) -> dict:
    run = _record(entities, "run", owner, ("tools", "requests"))
    if run["id"] != identity:
        raise ValueError("Journal Run 成员身份与标量 id 须一致")
    return run


def _map_key(encoded: str) -> str:
    value = json.loads(encoded)
    if isinstance(value, str):
        return value
    if isinstance(value, (list, dict)):
        raise ValueError("Journal map 键须为 JSON 标量")
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


def _snapshot(entities: dict, head: tuple) -> dict:
    snapshot = dict(entities.get(("snapshot", ""), {}))
    # 组件诊断属于当前进程；磁盘恢复后的公开视图使用空目录。
    snapshot["components"] = []
    snapshot.update(sequence=_u64(head[0]), next_id=_u64(head[1]))
    for namespace in ROOT_MAPS:
        snapshot[namespace] = {
            _map_key(key): value
            for key, value in entities.get((namespace, ""), {}).items()
        }
    for namespace in ROOT_LISTS:
        snapshot[namespace] = _list(entities, namespace)
    snapshot["collaboration"] = {
        field: _list(entities, f"collaboration.{field}")
        for field in COLLABORATION_LISTS
    }
    for namespace, restore in (("sessions", _session), ("runs", _run)):
        snapshot[namespace] = {
            _map_key(owner): restore(entities, owner, identity)
            for owner, identity in entities.get((namespace, ""), {}).items()
        }
    return snapshot


def read_snapshot(source: Path) -> dict:
    """从原 source 路径定位 SQLite，读取单个一致的持久根。

    尚未发布数据库时保留 sqlite3.OperationalError，轮询调用方可先检查
    source.with_suffix(".sqlite").exists()，再等待真实持久根出现。
    """
    with closing(_connect(source)) as connection, connection:
        connection.execute("BEGIN")
        head = connection.execute(
            "SELECT seq,next_id FROM entity_head WHERE singleton=1"
        ).fetchone()
        if head is None:
            raise ValueError("Journal 缺少持久实体根")
        return _snapshot(_entities(connection), head)


def durable_generation(source: Path) -> int:
    """只读持久写入代次，供精确写入次数与零写入断言使用。"""
    with closing(_connect(source)) as connection, connection:
        connection.execute("BEGIN")
        head = connection.execute(
            "SELECT generation FROM entity_head WHERE singleton=1"
        ).fetchone()
        if head is None:
            raise ValueError("Journal 缺少持久实体根")
        return head[0]


def read_legacy_fixture(source: Path) -> dict:
    """显式读取迁移前 JSONL 夹具的最后完整行，完整坏行直接报错。"""
    lines = source.read_bytes().split(b"\n")[:-1]
    if not lines:
        return {}
    snapshot = json.loads(lines[-1])
    if not isinstance(snapshot, dict):
        raise ValueError("Journal 旧夹具快照须为 JSON 对象")
    return snapshot
