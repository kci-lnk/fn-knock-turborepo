#!/usr/bin/env python3
"""Exercise the real v2 and v3 storage initializers on disposable synthetic data."""
import argparse
import contextlib
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile

SEED = Path(__file__).resolve().with_name("auth-performance-seed.py")


def verify(previous, candidate, sessions, noise_keys):
    with tempfile.TemporaryDirectory(prefix="auth-upgrade-") as work:
        directory = Path(work)
        source = directory / "state.sqlite3"
        output = directory / "legacy.sqlite3"
        (directory / ".auth-performance-owned").write_text("synthetic-auth-performance-v1")

        def invoke(binary, database, *arguments, success=True):
            env = {**os.environ, "FN_KNOCK_DATA_DIR": work, "FN_KNOCK_GATEWAY_CONFIG_DIR": work,
                   "FN_KNOCK_SQLITE_PATH": str(database), "HOME": work}
            # Existing offline CLI initializes storage without opening a listener.
            result = subprocess.run([binary, *(arguments or ("reset-panel-password",))],
                                    cwd=work, env=env, capture_output=True, timeout=120)
            if (result.returncode == 0) != success:
                raise RuntimeError(f"{binary.name} returned {result.returncode}: {result.stderr[-500:]!r}")

        invoke(previous, source)
        subprocess.run([sys.executable, SEED, directory, "session_touch", "--sessions", str(sessions),
                        "--noise-keys", str(noise_keys)],
                       check=True, stdout=subprocess.DEVNULL)
        with contextlib.closing(sqlite3.connect(source)) as db:
            assert db.execute("SELECT max(version) FROM schema_migrations").fetchone() == (2,)
            expected = db.execute("""SELECT key,value,expires_at_ms FROM kv_strings JOIN kv_keys USING(key)
                WHERE key GLOB 'fn_knock:session:*' ORDER BY key""").fetchall()
            assert len(expected) == sessions
            db.execute("INSERT INTO kv_keys VALUES ('fn_knock:whitelist:records','hash',NULL)")
            for kind in ("manual", "auto"):
                record = {"source": kind, "id": kind, "ip": "192.0.2.25", "status": "active",
                          "targetType": "ip", "createdAt": 1700000000, "expireAt": None}
                db.execute("INSERT INTO kv_hash VALUES ('fn_knock:whitelist:records',?,?)",
                           (kind, json.dumps(record)))
            db.commit()

        invoke(candidate, source)
        invoke(candidate, source)
        invoke(previous, source, success=False)
        with contextlib.closing(sqlite3.connect(source)) as db:
            assert db.execute("SELECT max(version) FROM schema_migrations").fetchone() == (3,)
            assert db.execute("""SELECT key,value,expires_at_ms FROM auth_sessions JOIN kv_keys USING(key)
                ORDER BY key""").fetchall() == expected
            assert db.execute("SELECT count(*) FROM kv_strings WHERE key GLOB 'fn_knock:authperf:noise:*'").fetchone() == (noise_keys,)
            for sql in ("SELECT session_id FROM auth_sessions WHERE ip='198.18.0.1'",
                        "SELECT session_id FROM auth_session_ips WHERE ip='198.18.0.1'",
                        "SELECT value FROM auth_bindings WHERE owner='authperf-session-0'"):
                assert "SEARCH" in db.execute("EXPLAIN QUERY PLAN " + sql).fetchone()[3]
            assert db.execute("SELECT count(*) FROM auth_bindings").fetchone() == (sessions,)
            assert db.execute("SELECT count(*) FROM auth_session_ips").fetchone() == (sessions,)
            config = db.execute("SELECT document_json FROM config_documents").fetchone()
            assert not db.execute("PRAGMA foreign_key_check").fetchall()

        invoke(candidate, source, "export-v2-database", source, output)
        invoke(candidate, source, "export-v2-database", source, output, success=False)
        invoke(previous, output)
        with contextlib.closing(sqlite3.connect(output)) as db:
            assert db.execute("SELECT max(version) FROM schema_migrations").fetchone() == (2,)
            assert db.execute("SELECT document_json FROM config_documents").fetchone() == config
            assert not db.execute("""SELECT 1 FROM kv_keys WHERE key GLOB 'fn_knock:session:*'
                OR key GLOB 'fn_knock:auth_mobility:*' OR key GLOB 'fn_knock:auth:subdomain_rule_grant*'""").fetchall()
            assert db.execute("SELECT field FROM kv_hash WHERE key='fn_knock:whitelist:records'").fetchall() == [("manual",)]
            assert db.execute("PRAGMA integrity_check").fetchall() == [("ok",)]
            assert not db.execute("PRAGMA foreign_key_check").fetchall()
        with contextlib.closing(sqlite3.connect(source)) as db:
            assert db.execute("SELECT count(*) FROM auth_sessions").fetchone() == (sessions,)
        print(f"Verified v2 -> v3 -> v2 with {sessions} sessions, bindings and IPs and {noise_keys} unrelated keys")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("previous", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("--noise-keys", type=int, default=0)
    parser.add_argument("--sessions", type=int, default=64)
    args = parser.parse_args()
    if not __debug__:
        parser.error("verification requires Python assertions")
    verify(args.previous.resolve(strict=True), args.candidate.resolve(strict=True), args.sessions, args.noise_keys)
