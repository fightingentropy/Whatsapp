#!/usr/bin/env python3
"""Compare a detached prior agent with a Blood executable staged without any dylib.

The reference directory needs the 'whatsapp' launcher and its own detached
'libwhatsapp_fixture.dylib'. The candidate is just the new 'whatsapp' file.
Both run with synthetic profiles. Only observed_at and JSON key order may vary.
"""
import argparse
import base64
import hashlib
import json
from pathlib import Path
import runpy
import shutil
import sqlite3
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
PIXEL = base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=")
POLICY = """(version 1)(allow default)(deny network*)(deny process-fork)(deny file-write*)
(deny file-read* (regex #"/Library/Keychains/"))
(allow file-write* (subpath (param "Scratch")) (literal "/dev/null"))"""


def pdf():
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R /Resources << >> >>",
        b"<< /Length 0 >>\nstream\nendstream",
    ]
    data = b"%PDF-1.4\n"
    offsets = []
    for n, obj in enumerate(objects, 1):
        offsets.append(len(data))
        data += f"{n} 0 obj\n".encode() + obj + b"\nendobj\n"
    offset = len(data)
    data += b"xref\n0 5\n0000000000 65535 f \n"
    data += b"".join(f"{p:010} 00000 n \n".encode() for p in offsets)
    data += b"trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n"
    return data + str(offset).encode() + b"\n%%EOF\n"


def fill(home):
    db = runpy.run_path(str(HERE/"smoke.py"))["store"](home)
    runpy.run_path(str(HERE/"archive_checks.py"))["populate"](db, home)
    cache = db.parent.parent/"cache/media"
    text = cache/"unicode.md"
    text.write_text("Aé🌐e\u0301\n世界", encoding="utf8")
    private = "DO_NOT_LEAK_PRIVATE_FIELD"
    item = dict(mime="text/plain", size=0, path=str(text), state=private, reference=private)
    cases = [
        dict(kind="text", text="links & 📸", preview=dict(url="https://example.invalid", ignored=private)),
        dict(kind="image", media=item),
        dict(kind="video", media=item, seconds=65537, gif=False),
        dict(kind="audio", media=item, voice_note=True, waveform=[3, 18, 255]),
        dict(kind="sticker", media=item, animated=True),
        dict(kind="document", media=item, file_name="unicode.md", pages=1),
        dict(kind="location", latitude=2.25, longitude=-1.5, name="place"),
        dict(kind="contact", display_name="Example", vcard="sample"),
        dict(kind="poll", question="Q", options=["A", "B"]),
        dict(kind="revoked"),
        dict(kind="view_once", what="message"),
        dict(kind="view_once", what="video", opened=True),
        dict(kind="unsupported", what="Legacy"),
        dict(kind="legacy"), dict(kind="sticker", media=item),
        dict(kind="audio", media=item, voice_note=True, waveform=[0.1]),
        dict(kind="text", text=42), dict(kind="text", text="x"*270000),
        dict(kind="text", text="x"*1048576),
    ]
    files = [("tiny.png", PIXEL), ("fixture.pdf", pdf()), ("invalid.txt", b"\xff"),
             ("file.bin", b"\x00"), ("blank.txt", b""), ("wrong.png", PIXEL[:10])]
    for name, payload in files:
        path = cache/name
        path.write_bytes(payload)
        cases.append(dict(kind="document", file_name=name, media=dict(
            size=len(payload), mime="application/octet-stream", path=str(path))))
    user = dict(user="123", id="fixture@lid", ignored=private)
    quote = json.dumps(dict(id="m1", sender="user", summary="quoted", mentions=[user]))
    icons = json.dumps([dict(sender="other", from_me=False, emoji="👋", ignored=private, sent_at=0),
                        dict(sender="self", from_me=True, emoji="🙂", sent_at=9)])
    con = sqlite3.connect(db)
    with con:
        con.execute("INSERT INTO chats VALUES('123@s.whatsapp.net','Alias','direct',400,0,0,1,'invalid')")
        for n, body in enumerate(cases):
            con.execute("""INSERT INTO messages VALUES('123@s.whatsapp.net',?,'fixture@lid','Other',
                ?,?,?,?,?,?,0,1,'fixture')""",
                        (f"test{n}", n%2, 500+n, json.dumps({**body, "unknown":private}),
                         quote if n%2 else "{", icons, json.dumps([user])))
        con.execute("INSERT INTO message_search(rowid,search_text) SELECT rowid,search_text FROM messages WHERE search_text='fixture'")
    con.close()
    return db, cases


def malformed(home, compare):
    # Same generated column, external-content index and case-sensitive trigram
    # tokenizer as the production archive. Only synthetic data goes in.
    root = home/"damaged"
    db = runpy.run_path(str(HERE/"smoke.py"))["store"](root)
    rows = [
        ('content', '{"kind":"text","text":"first","text":"second"}'),
        ('content', r'{"kind":"text","text":"first","\u0074ex\u0074":"second"}'),
        ('content', r'{"kind":"text","\u006bind":"revoked","text":"first"}'),
        ('content', '{"kind":"text","text":"a",}'),
        ('content', '{"kind":"text","text":"a\u0001b"}'),
        ('content', '{"kind":"text","text":"a\nb"}'),
        ('content', '{"kind":"text","text":"a\tb"}'),
        ('content', r'{"kind":"text","text":"a\u0001b"}'),
        ('content', r'{"kind":"text","text":"\ud800"}'),
        ('content', r'{"kind":"text","text":"a","preview":{"url":"1","\u0075rl":"2"}}'),
        ('content', r'{"kind":"image","media":{"mime":"x","size":0,"size":7}}'),
        ('content', '{"kind":"audio","waveform":[-0],"voice_note":false,"media":{"mime":"x","size":1}}'),
        ('content', '{"kind":"text","text":null}'),
        ('content', 'null'),
        ('content', None),
        ('content', '\ufeff{"kind":"text","text":"body"}'),
        ('content', '{"kind":"text","text":"ok","unused":0,"unused":1}'),
        ('content', '{"kind":"text","text":"ok","unknown":{"text":"a","text":"b"}}'),
        ('content', '{"kind":"text","text":"ok","unknown":'+'['*127+'0'+']'*127+'}'),
        ('content', '{"kind":"text","text":"ok","unknown":{"x":1,}}'),
        ('content', '{"kind":"text","text":"ok","preview":{"url":"a","title":null}}'),
        ('quoted', None),
        ('quoted', 'null'),
        ('quoted', '{"sender":"a","id":"1","summary":"x","id":"2"}'),
        ('quoted', '{"sender":"a","id":"1","summary":"x","mentions":[{"user":"a","id":"a","id":"b"}]}'),
        ('quoted', r'{"sender":"a","id":"1","summary":"x","\u0073ummary":"y"}'),
        ('reactions', '[{"sender":"a","from_me":true,"emoji":"😀","sent_at":1,"sent_at":2}]'),
        ('reactions', '[{"sender":"a","from_me":true,"emoji":"😀","sent_at":-0}]'),
        ('reactions', '[{"sender":"a","from_me":true,"emoji":"😀"},]'),
        ('reactions', 'null'),
        ('mentions', '[{"user":"x","id":"1","id":"2"}]'),
        ('mentions', r'[{"user":"x","id":"1","\u0069d":"2"}]'),
        ('mentions', '[{"user":"x","id":"1"},{"user":"x","id":"2"}]'),
        ('mentions', '[{"user":"a","id":null}]'),
        ('mentions', 'null'),
        ('mentions', None),
    ]
    writer = sqlite3.connect(db)
    with writer:
        for i, (field, value) in enumerate(rows):
            slots = dict(content='{"kind":"text","text":"Control row"}', quoted=None, reactions="[]", mentions="[]")
            slots[field] = value
            writer.execute("""INSERT INTO messages VALUES('local-test',?,'fixture','Test',0,100,
                            ?,?,?,?,0,0)""", (f"damaged{i}", *slots.values()))
        writer.executescript("""
            ALTER TABLE messages ADD COLUMN search_text TEXT GENERATED ALWAYS AS (
              CASE WHEN json_valid(content) THEN lower(
                coalesce(json_extract(content, '$.text'), '') || char(10) ||
                coalesce(json_extract(content, '$.caption'), '') || char(10) ||
                coalesce(json_extract(content, '$.file_name'), '') || char(10) ||
                coalesce(json_extract(content, '$.question'), '') || char(10) ||
                coalesce(json_extract(content, '$.display_name'), '') || char(10) ||
                coalesce(json_extract(content, '$.name'), '')) ELSE '' END) VIRTUAL;
            CREATE INDEX messages_by_global_time ON messages(timestamp DESC);
            CREATE VIRTUAL TABLE message_search USING fts5(search_text, content='messages',
                content_rowid='rowid', tokenize='trigram case_sensitive 1');
            INSERT INTO message_search(message_search) VALUES ('rebuild');
        """)
    writer.close()
    before = hashlib.sha256(db.read_bytes()).digest()
    for i in range(len(rows)):
        key = dict(chat_id="local-test",message_id=f"damaged{i}")
        compare("agent","--data-dir",db.parent.parent,"call","get_message",json.dumps(key))
    result = compare("agent","--data-dir",db.parent.parent,"call","search_messages",'{"query":"ARCHIVE"}')
    assert [m["id"] for m in result["messages"]]==["m1"]
    assert hashlib.sha256(db.read_bytes()).digest()==before


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("reference", type=Path)
    ap.add_argument("candidate", type=Path)
    args = ap.parse_args()
    with tempfile.TemporaryDirectory(prefix="whatsapp-agent-") as tmp:
        home = Path(tmp).resolve()
        db, cases = fill(home)
        profile = str(db.parent.parent)
        env = dict(HOME=str(home), CFFIXED_USER_HOME=str(home), TMPDIR=str(home)+"/",
                   PATH="/usr/bin:/bin", LANG="en_US.UTF-8")
        before = hashlib.sha256(db.read_bytes()).digest()
        paths = []
        for label, source in [("old", args.reference/"whatsapp"), ("new", args.candidate)]:
            stage = home/label
            stage.mkdir()
            shutil.copy2(source, stage/"whatsapp")
            if label=="old":
                library = "libwhatsapp_fixture.dylib"
                shutil.copy2(args.reference/library, stage/library)
            for file in stage.iterdir():
                subprocess.run(["codesign","--force","--sign","-",file], check=True, capture_output=True)
            paths.append(stage/"whatsapp")
        count = 0

        def run(binary, words):
            cmd = ["/usr/bin/sandbox-exec", "-D", f"Scratch={home}", "-p", POLICY, binary, "--demo", *words]
            p = subprocess.run(cmd, capture_output=True, cwd=home, env=env, timeout=12)
            assert p.returncode in (0, 1), (binary.name, words, p.returncode, p.stderr[:150])
            assert b"DO_NOT_LEAK_PRIVATE_FIELD" not in p.stdout
            result = json.loads(p.stdout)
            if p.returncode==0 and "instructions" not in result:
                assert result.pop("observed_at").endswith("Z")
            return p.returncode, result

        def compare(*words):
            nonlocal count
            count += 1
            old, new = [run(binary, words) for binary in paths]
            if json.dumps(old,sort_keys=True)!=json.dumps(new,sort_keys=True):
                def preview(obj):
                    return json.dumps(obj,sort_keys=True,ensure_ascii=False)[:700]
                raise AssertionError((count, preview(words),preview(old),preview(new)))
            return old[1]

        def call(name, fields):
            params = fields if isinstance(fields,str) else json.dumps(fields, ensure_ascii=False)
            return compare("agent","--data-dir",profile,"call",name,params)

        compare("agent","--data-dir",profile,"tools")
        compare("agent","--data-dir",profile,"status","--")
        compare("agent","--data-dir","missing","status","--data-dir="+profile)
        compare("--demo-page","ignored","agent","status","--data-dir",profile)
        compare("--renderer=open-gl","agent","--data-dir="+profile,"call","--","status")
        compare("agent","--data-dir","missing","status")
        compare("agent","--data-dir","missing","call","list_chats")
        assert not (home/"missing").exists()
        alias = "fixture@lid"
        for i, body in enumerate(cases):
            params=dict(chat_id=alias, message_id=f"test{i}")
            row=call("get_message", params)
            assert row["chat_id"]=="123@s.whatsapp.net"
            if i==3:
                assert "waveform" not in row["content"]
            if "media" in body or i<2:
                call("read_attachment",params)
        for off in range(10):
            call("read_attachment",dict(chat_id=alias, message_id="test5", offset=off, max_chars=3))
        for name, base in [("list_chats",{}), ("read_messages",dict(chat_id=alias)),
                           ("search_messages",dict(query="fixture"))]:
            cursor = None
            for _ in range(30):
                page = call(name,dict(base, cursor=cursor, limit=3))
                cursor = page["next_cursor"]
                if cursor is None:
                    break
                call(name,dict(base,cursor=cursor+"="))
            else:
                raise AssertionError("cursor loop")
        call("get_message", '{"chat_id":"team","message_id":"a","chat_id":"old"}')
        call("read_messages", '{"chat_id":"old","chat_id":"team","limit":1,"limit":2}')
        call("list_chats", '{"limit":0,"limit":2}')
        call("read_attachment", '{"chat_id":"old","message_id":"missing","message_id":"doc"}')
        for term in ("\u00a0","\u3000","\u2007","\u0085","\u2028","\u2029","\v"," \u202f\n","\u200b"," \u3000a"):
            call("search_messages",dict(query=term))
        for bad in [{"query":None},{"query":True},{"query":1},{"limit":True},{"limit":2.1},{"cursor":{}}]:
            call("list_chats",bad)
        for params in ['{"chat_id":"old","since":-0}', '{"chat_id":"old","since":-9223372036854775808}',
                       '{"chat_id":"old","before":9223372036854775807}', '{"chat_id":"old","since":0.0}']:
            call("read_messages",params)
        assert hashlib.sha256(db.read_bytes()).digest()==before
        # A second connection owns the WAL. Neither version may expose an
        # uncommitted row, or miss it on a fresh request after commit.
        writer = sqlite3.connect(db)
        try:
            assert writer.execute("PRAGMA journal_mode=WAL").fetchone()[0] == "wal"
            writer.execute("BEGIN IMMEDIATE")
            writer.execute("INSERT INTO chats VALUES('new','New','direct',1,0,0,0,'[]')")
            assert call("status",{})["chat_count"] == 4
            writer.commit()
            assert call("status",{})["chat_count"] == 5
        finally:
            writer.close()
        # Discovery must open the same profile path without requiring the GUI.
        default = home / "Library/Application Support/org.erlin.whatsapp"
        default.mkdir(parents=True)
        shutil.copy2(db, default / "archive.db")
        # Test the candidate before a reference connection can create the WAL sidecars.
        sidecars = [default / ("archive.db"+suffix) for suffix in ("-wal","-shm")]
        assert not any(p.exists() for p in sidecars)
        rc, first = run(paths[1], ["agent", "status"])
        assert rc == 0 and first["chat_count"] == 5, first
        assert not any(p.exists() for p in sidecars)
        assert compare("agent","status")["chat_count"] == 5
        malformed(home, compare)
        assert not list(home.rglob("session.db"))
        print(f"{count} paired agent cases matched across all content variants, attachments, filters, cursors and CLI forms.")


if __name__=="__main__":
    main()
