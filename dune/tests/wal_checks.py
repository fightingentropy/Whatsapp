#!/usr/bin/env python3
"""Exercise the packaged agent on synthetic WAL transitions, with no profile writes."""
import argparse
import concurrent.futures
import hashlib
import json
from pathlib import Path
import shutil
import sqlite3
import subprocess
import tempfile
import threading
import time

POLICY = """(version 1)(allow default)(deny network*)(deny process-fork)(deny file-write*)
(deny file-read* (regex #"/Library/Keychains/"))
(allow file-write* (subpath (param "Scratch")) (literal "/dev/null"))"""


def exercise(binary):
    binary = Path(binary).resolve()
    if binary.is_dir():
        binary /= "Contents/MacOS/whatsapp"
    with tempfile.TemporaryDirectory(prefix="whatsapp-wal-") as tmp:
        home = Path(tmp).resolve()
        scratch = home / "scratch"
        scratch.mkdir()
        env = dict(HOME=str(home), CFFIXED_USER_HOME=str(home), TMPDIR=str(scratch)+"/",
                   PATH="/usr/bin:/bin", LANG="en_US.UTF-8")
        profile = home / "offline #?% 会议"
        db = profile / "state/archive.db"
        db.parent.mkdir(parents=True)
        sidecars = [Path(str(db)+suffix) for suffix in ("-wal", "-shm")]

        def status(root=profile, *, allow_closed=False):
            cmd = ["/usr/bin/sandbox-exec", "-D", f"Scratch={scratch}", "-p", POLICY, binary,
                   "--demo", "agent", "--data-dir", root, "status"]
            p = subprocess.run(cmd, capture_output=True, cwd=home, env=env, timeout=12)
            if allow_closed and p.returncode == 1:
                assert json.loads(p.stdout)["error"]["code"] == "archive_query_failed"
                return None
            assert p.returncode == 0, (p.returncode, p.stdout[:160], p.stderr[:160])
            body = json.loads(p.stdout)
            assert body["archive_available"]
            return body["chat_count"]

        def checkpointed(expected):
            assert not any(p.exists() for p in sidecars)
            digest = hashlib.sha256(db.read_bytes()).digest()
            assert status() == expected
            assert not any(p.exists() for p in sidecars)
            assert hashlib.sha256(db.read_bytes()).digest() == digest

        writer = sqlite3.connect(db)
        try:
            assert writer.execute("PRAGMA journal_mode=WAL").fetchone()[0] == "wal"
            writer.executescript("""
                CREATE TABLE chats(id INTEGER PRIMARY KEY);
                CREATE TABLE messages(timestamp INTEGER);
                INSERT INTO chats DEFAULT VALUES;
            """)
        finally:
            writer.close()
        # Never open with a reference reader first: it may silently create both sidecars.
        checkpointed(1)
        writer = sqlite3.connect(db)
        try:
            writer.execute("PRAGMA wal_autocheckpoint=0")
            writer.execute("INSERT INTO chats DEFAULT VALUES")
            assert status() == 1
            writer.commit()
            assert all(p.exists() for p in sidecars) and sidecars[0].stat().st_size > 32
            assert status() == 2
            # A detached copy with committed WAL but no shared memory may be
            # unreadable to SQLite. Never report a stale main-file snapshot.
            orphan = home / "no-shm"
            dest = orphan / "state"
            dest.mkdir(parents=True)
            for file in (db, sidecars[0]):
                shutil.copy2(file, dest / file.name)
            assert status(orphan, allow_closed=True) in (None, 2)
            assert not (dest / sidecars[1].name).exists()
        finally:
            writer.close()
        checkpointed(2)

        # Readers racing an open, commit and close must observe an actual snapshot
        # during their call. A stale checkpoint predating the call is never valid.
        committed = started = 2
        stop = threading.Event()

        def transition():
            nonlocal started, committed
            while not stop.is_set():
                writer = sqlite3.connect(db)
                try:
                    started += 1
                    writer.execute("INSERT INTO chats DEFAULT VALUES")
                    time.sleep(0.006)
                    writer.commit()
                    committed += 1
                    time.sleep(0.006)
                finally:
                    writer.close()
                time.sleep(0.006)

        with concurrent.futures.ThreadPoolExecutor(max_workers=1) as executor:
            future = executor.submit(transition)
            try:
                for _ in range(16):
                    low = committed
                    observed = status()
                    high = started
                    assert low <= observed <= high, (low, observed, high)
            finally:
                stop.set()
                future.result(timeout=12)
        assert committed > 2
        checkpointed(committed)
        print("Read-only checkpoint, uncommitted and committed WAL, and 16 concurrent transitions passed.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application", type=Path)
    exercise(parser.parse_args().application)
