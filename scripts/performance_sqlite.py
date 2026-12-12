"""Read only bounded SQLite facts needed by the isolated PTY prerequisite."""

import json
import sqlite3
from pathlib import Path


class SQLiteFacts:
    """Keep one readonly connection; read agent identities in one transaction."""

    def __init__(self, source):
        self.path = Path(source).with_suffix(".sqlite")
        self.connection = None
        self.closed = False

    def snapshot(self):
        if self.closed or not self.path.exists():
            return {"agents": {}}
        if self.connection is None:
            self.connection = sqlite3.connect(
                self.path.as_uri() + "?mode=ro", uri=True, timeout=1
            )
        db = self.connection
        db.execute("BEGIN")
        try:
            rows = db.execute(
                "SELECT k,body FROM entity_chunks "
                "WHERE namespace='agents' AND owner='' ORDER BY k,ordinal"
            ).fetchall()
            chunks = {}
            for key, body in rows:
                chunks.setdefault(key, bytearray()).extend(body)
            agents = {json.loads(key): json.loads(body) for key, body in chunks.items()}
            return {"agents": {str(key): value for key, value in agents.items()}}
        finally:
            db.rollback()

    def close(self):
        self.closed = True
        if self.connection is not None:
            self.connection.close()
            self.connection = None
