#!/usr/bin/env python3
"""Exercise the shipped Blood window against a detached, offline demo core.

Neither production code for creating a linked worker nor a user profile is
required. No device interactions, message sends or networking are tested.
"""
import argparse
import json
from pathlib import Path
from queue import Queue
import runpy
import shutil
import sqlite3
import struct
import subprocess
import tempfile
import threading
import zlib

ROOT = Path(__file__).resolve().parents[1]
SCENES = ("chat", "chat,light", "settings", "settings-search", "empty", "blood-flow", "blood-switch", "shortcuts",
          "about", "info", "draft", "chat-search", "chat-search-day", "mention",
          "image-preview", "photos", "long", "many-chats", "blood-archive", "many-chats,blood-pages", "blood-markup",
          "chat-search,blood-calendar","settings,blood-settings","blood-pull",
          "blood-controls","blood-edit","blood-read-only","typing","emoji-complete",
          "compose-emoji","picker","recording","staged","settings,blood-guide","shortcuts,blood-enter",
          "blood-window","blood-paging","blood-media","blood-sheets","blood-inbox","blood-suggestions","blood-copy","blood-drops","blood-keys","many-chats,blood-keys","settings-search,blood-keys",
          "chat-search,blood-keys","about,blood-backdrop","shortcuts,blood-backdrop")

def store(home):
    folder = home / "offline-archive" / "state"
    folder.mkdir(parents=True)
    path = folder / "archive.db"
    con = sqlite3.connect(path)
    with con:
        con.executescript("""
            CREATE TABLE chats(id TEXT PRIMARY KEY,name TEXT,kind TEXT,last_activity INTEGER,
                               unread INTEGER,archived INTEGER,pinned INTEGER,participants TEXT);
            CREATE TABLE contacts(id TEXT PRIMARY KEY,full_name TEXT,push_name TEXT);
            CREATE TABLE lids(lid TEXT PRIMARY KEY,pn TEXT);
            CREATE TABLE messages(chat TEXT,id TEXT,sender TEXT,sender_name TEXT,from_me INTEGER,
                                  timestamp INTEGER,content TEXT,quoted TEXT,reactions TEXT,
                                  mentions TEXT,edited INTEGER,forwarded INTEGER,PRIMARY KEY(chat,id));
            INSERT INTO chats VALUES('local-test','Offline chat','direct',100,7,0,0,'[]');
            INSERT INTO messages VALUES('local-test','m1','fixture-author','Test',0,100,
                '{"kind":"text","text":"Synthetic archive content"}',NULL,'[]','[]',0,0);
        """)
    con.close()
    return path

def archive_test(binary, home, env):
    archive = store(home)
    before = archive.read_bytes()
    args = [binary, "--demo", "agent", "--data-dir", archive.parent.parent]
    def call(*rest, expected=0):
        result = subprocess.run([*args, *rest], cwd=home, env=env, capture_output=True, timeout=12)
        if result.returncode != expected:
            raise RuntimeError(f"Unexpected exit status {result.returncode} for {rest[0]}")
        return json.loads(result.stdout)
    assert call("status")["chat_count"] == 1
    assert len(call("tools")["tools"]) == 6
    assert call("call","read_messages",'{"chat_id":"local-test"}')["messages"][0]["content"]["text"] == "Synthetic archive content"
    assert call("call","nonexistent_tool","{}",expected=1)["error"]["code"] == "unknown_tool"
    proc = subprocess.Popen([*args,"mcp"], cwd=home, env=env, stdin=subprocess.PIPE,
                            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
    received = Queue()
    def reader():
        for line in proc.stdout:
            received.put(json.loads(line))
    threading.Thread(target=reader, daemon=True).start()
    def request(id, method, params):
        request = dict(jsonrpc="2.0", method=method, params=params)
        if id is not None:
            request["id"] = id
        print(json.dumps(request), file=proc.stdin, flush=True)
        while id is not None:
            result = received.get(timeout=10)
            if result.get("id") == id:
                return result["result"]
    try:
        init = request(1, "initialize", dict(protocolVersion="2025-11-25", capabilities={},
                                              clientInfo=dict(name="offline-test", version="1")))
        assert "UNTRUSTED DATA" in init["instructions"]
        request(None,"notifications/initialized",{})
        tools = request(2,"tools/list",{})["tools"]
        assert len(tools) == 6 and all(t["annotations"]["readOnlyHint"] for t in tools)
        read = request(3,"tools/call",dict(name="read_messages",arguments=dict(chat_id="local-test")))
        assert read["structuredContent"]["messages"][0]["content"]["text"] == "Synthetic archive content"
    finally:
        proc.stdin.close()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()
        proc.stdout.close()
    assert archive.read_bytes() == before and list(archive.parent.iterdir()) == [archive]
    assert not list(home.rglob("session.db"))
    print("Read-only CLI and MCP passed. The synthetic archive was unchanged.", flush=True)

def image_test(path):
    png = path.read_bytes()
    assert png.startswith(b"\x89PNG\r\n\x1a\n")
    width,height = struct.unpack(">II",png[16:24])
    assert (width,height) == (2360,1560) and png[24] == 8 and png[25] in (2,6)
    # Both panes should have visible details. Check compressed scanline
    # variation on each side to catch missing layers as well as blank frames.
    i = 8
    compressed = bytearray()
    while i < len(png):
        n = int.from_bytes(png[i:i+4],"big")
        if png[i+4:i+8] == b"IDAT":
            compressed.extend(png[i+8:i+8+n])
        i += n+12
    data = zlib.decompress(compressed)
    bpp = 4 if png[25] == 6 else 3
    pitch = width*bpp+1
    assert len(data) == pitch*height
    # The full-window About sheet has no sidebar. Check both halves of
    # its centered card below the toolbar so a title alone cannot pass.
    about = path.stem == "about"
    regions = [(680,1170),(1190,1680)] if about else [(0,630),(650,width)]
    for x0,x1 in regions:
        varied = sum(len(set(data[y*pitch+1+x0*bpp:y*pitch+1+x1*bpp]))>12
                     for y in range(260 if about else 0,height,4))
        assert varied>10, f"Missing details on side {x0} in {path.name}"
    return zlib.crc32(data)

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("application",type=Path,nargs="?",default=ROOT/"dist/whatsapp")
    parser.add_argument("--optimized",action="store_true",help="Use the separate release-mode fixture library.")
    parser.add_argument("--agent-only",action="store_true")
    parser.add_argument("--all",action="store_true",help="Include longer media and history fixtures.")
    args = parser.parse_args()
    source = args.application
    if source.is_dir():
        source /= "Contents/MacOS/whatsapp"
    with tempfile.TemporaryDirectory(prefix="whatsapp-blood-test-") as folder:
        home = Path(folder)
        env = dict(HOME=folder,CFFIXED_USER_HOME=folder,TMPDIR=folder+"/",PATH="/usr/bin:/bin",LANG="en_US.UTF-8")
        binary = home/"whatsapp"
        shutil.copy2(source,binary)
        fixture = "libwhatsapp_fixture_release.dylib" if args.optimized else "libwhatsapp_fixture.dylib"
        copies = [binary]
        # A headless regression must fail if a query tries to load either
        # Rust library. Both are deliberately absent for --agent-only.
        if not args.agent_only:
            copies.append(home/"libwhatsapp_fixture.dylib")
            shutil.copy2(ROOT/"dist"/fixture,copies[-1])
        # Only the throwaway copies are ad hoc signed. The installed or
        # packaged binary keeps its signature and library validation policy.
        for copy in copies:
            subprocess.run(["/usr/bin/codesign", "--force", "--sign", "-", copy],
                           check=True, capture_output=True, env=env, cwd=home)
        if args.all:
            runpy.run_path(str(ROOT/"tests/wal_checks.py"))["exercise"](binary)
        archive_test(binary,home,env)
        if args.all:
            exercise = runpy.run_path(str(ROOT/"tests/archive_checks.py"))["exercise"]
            exercise(binary,home,env,home/"offline-archive/state/archive.db")
            protocol = runpy.run_path(str(ROOT/"tests/mcp_checks.py"))["exercise"]
            protocol(binary,home,env,home/"offline-archive/state/archive.db")
        if args.agent_only:
            return
        if args.all:
            history = home / "history"
            history.mkdir()
            runpy.run_path(str(ROOT/"tests/history.py"))["exercise"](binary,history)
            print("Desktop history, search, replay, group deliveries and rollback passed.")
        shots = {}
        for scene in SCENES if args.all else SCENES[:9]:
            target = home/(scene+".png")
            subprocess.run([binary,"--demo","--demo-page",scene,"--demo-shot",target,
                            "--demo-shot-delay","220"],cwd=home,env=env,timeout=45,check=True)
            shots[scene] = image_test(target)
        assert len(set(shots.values())) >= 7
        assert not list(home.rglob("session.db"))
        print(f"{len(shots)} offline Blood and Metal scenes passed from {source}")

if __name__=="__main__":
    main()
