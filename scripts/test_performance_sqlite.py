"""SQLite projection observations must follow committed entity generations."""

import json
import sqlite3
import tempfile
import unittest
from pathlib import Path

from performance_sqlite import SQLiteFacts


class SQLiteFactsTests(unittest.TestCase):
    def test_readonly_observer_follows_transactions_and_deletion(self):
        with tempfile.TemporaryDirectory() as root:
            source = Path(root) / "journal.jsonl"
            facts = SQLiteFacts(source)
            self.assertEqual(facts.snapshot(), {"agents": {}})
            with sqlite3.connect(source.with_suffix(".sqlite")) as db:
                db.execute("PRAGMA journal_mode=WAL")
                db.execute(
                    "CREATE TABLE entity_chunks(namespace TEXT, "
                    "owner TEXT,k TEXT,ordinal INT,body BLOB)"
                )
                body = json.dumps({"id": 2, "current": None}).encode()
                db.execute(
                    "INSERT INTO entity_chunks VALUES(?,?,?,?,?)",
                    ("agents", "", "2", 0, body),
                )
                db.commit()
                self.assertEqual(facts.snapshot()["agents"]["2"]["id"], 2)
                db.execute("DELETE FROM entity_chunks")
                self.assertIn("2", facts.snapshot()["agents"])
                db.commit()
                self.assertEqual(facts.snapshot(), {"agents": {}})
            facts.close()
            self.assertEqual(facts.snapshot(), {"agents": {}})

    def test_cpu_pressure_is_real_and_reaped(self):
        import time

        from performance_pressure import cpu_pressure

        with cpu_pressure() as pid:
            time.sleep(0.1)
            self.assertTrue(Path(f"/proc/{pid}").exists())
        self.assertFalse(Path(f"/proc/{pid}").exists())


if __name__ == "__main__":
    unittest.main()
