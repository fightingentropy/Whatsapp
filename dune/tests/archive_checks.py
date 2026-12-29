"""Replay the production Blood read path against a temporary SQLite archive only."""
import json
import sqlite3
import subprocess
import threading
from queue import Queue


def populate(db, home):
    root = db.parent.parent
    media = root/"cache"/"media"
    media.mkdir(parents=True)
    note = media/"fixture.txt"
    note.write_text("Aé💬語Z", encoding="utf-8")
    outside = home/"denied.txt"
    outside.write_text("unavailable", encoding="utf-8")
    (media/"escape.txt").symlink_to(outside)

    connection = sqlite3.connect(db)
    with connection:
        connection.executescript("""
            ALTER TABLE messages ADD COLUMN search_text TEXT;
            UPDATE messages SET search_text = 'synthetic archive content';
            INSERT INTO chats VALUES('old','Old 10%_Test','direct',200,9,1,0,'[]');
            INSERT INTO chats VALUES('team','Team','group',200,1,0,1,'["a","b"]');
            INSERT INTO contacts VALUES('123@s.whatsapp.net','Offline author','push');
            INSERT INTO lids VALUES('fixture','123');
            CREATE VIRTUAL TABLE message_search USING fts5(search_text, tokenize='trigram');
        """)

        def add(chat, key, ts, text, path=None):
            if path is None:
                body = dict(kind="text",text=text)
            else:
                body = dict(kind="document", file_name=path.name, caption=text,
                            media=dict(mime="text/plain",size=12,path=str(path)))
            folded = text.translate(str.maketrans("ABCDEFGHIJKLMNOPQRSTUVWXYZ","abcdefghijklmnopqrstuvwxyz"))
            connection.execute("""INSERT INTO messages VALUES(?,?,'fixture@lid','Other',0,?,?,NULL,
                                '[]','[]',0,0,?)""", (chat,key,ts,json.dumps(body),folded))

        add("old","a",105,'Été 💬 10%_Test "double" \\slash')
        add("old","b",105,"pencil")
        add("team","a",105,"pencil")
        add("old","doc",111,"downloaded note",note)
        add("old","link",112,"forbidden note",media/"escape.txt")
        add("old","missing",113,"not downloaded",media/"missing.txt")
        connection.execute("INSERT INTO message_search(rowid,search_text) SELECT rowid,search_text FROM messages")
    connection.close()


def exercise(binary,home,env,db):
    populate(db,home)
    before = db.read_bytes()
    prefix = [binary,"--demo","agent","--data-dir",db.parent.parent]
    count = 0

    def call(tool, params=None, error=None):
        nonlocal count
        count += 1
        args = params if isinstance(params,str) else json.dumps(params or {},ensure_ascii=False)
        out = subprocess.run([*prefix,"call",tool,args],cwd=home,env=env,
                             timeout=12,capture_output=True)
        assert out.returncode == int(bool(error)), (tool,out.returncode)
        assert not out.stderr
        reply = json.loads(out.stdout)
        if error:
            assert reply["error"]["code"] == error, (tool,error)
        else:
            assert reply["scope"] == "local_archive_only"
            assert reply["untrusted_content"] is True and reply["observed_at"]
        return reply

    assert call("status")["chat_count"] == 3
    assert call("status","[]")["chat_count"]==3
    assert call("list_chats",'["10%_",5,null]')["chats"][0]["id"]=="old"
    assert call("read_messages",'["old",null,null,null,1,null]')["messages"][0]["id"]=="missing"
    assert call("search_messages",'[null,"PENCIL",null,null,1,null]')["messages"][0]["id"]=="a"
    assert call("get_message",'["old","a"]')["chat_id"]=="old"
    assert call("read_attachment",'["old","doc",null,1,3]')["text"]=="é💬語"
    page = call("list_chats",dict(limit=1))
    assert page["chats"][0]["id"] == "team"
    assert page["chats"][0]["participant_count"] == 2
    next_page = call("list_chats",dict(limit=1,cursor=page["next_cursor"]))
    assert next_page["chats"][0]["archived"]
    assert call("list_chats",dict(query="10%_"))["chats"][0]["id"] == "old"
    call("list_chats",dict(query="other",cursor=page["next_cursor"]), "invalid_arguments")
    first = call("read_messages",dict(chat_id="old",limit=2))
    assert [m["id"] for m in first["messages"]] == ["link","missing"]
    earlier = call("read_messages",dict(chat_id="old",limit=2,cursor=first["next_cursor"]))
    assert [m["id"] for m in earlier["messages"]] == ["b","doc"]
    call("read_messages",dict(chat_id="team",cursor=first["next_cursor"]), "invalid_arguments")
    msg = call("get_message",dict(chat_id="old",message_id="a"))
    assert msg["sender_name"] == "Offline author"
    assert msg["sender_id"] == "123@s.whatsapp.net"
    for query in ["Été","10%_","%","_","\\","💬",'e" ',"\\Slash",'"double"',"💬 1"]:
        hits = call("search_messages",dict(query=query))["messages"]
        assert [(m["chat_id"],m["id"]) for m in hits] == [("old","a")], query
    for query in ["été","%_bad","' OR 1=1 --"," NOT "]:
        assert not call("search_messages",dict(query=query))["messages"]
    filters = dict(query="Pencil",limit=1,since=105,before=106)
    hit = call("search_messages",filters)
    assert hit["messages"][0]["chat_id"] == "team"
    more = call("search_messages",dict(**filters,cursor=hit["next_cursor"]))
    assert more["messages"][0]["chat_id"] == "old"
    call("search_messages",dict(query="other",cursor=hit["next_cursor"]), "invalid_arguments")
    doc = dict(chat_id="old",message_id="doc")
    chunk = call("read_attachment",dict(**doc,offset=1,max_chars=3))
    assert chunk["text"] == "é💬語" and chunk["next_offset"] == 4
    assert call("read_attachment",dict(**doc,offset=4))["text"] == "Z"
    for key in ["link","missing"]:
        call("read_attachment",dict(chat_id="old",message_id=key),"attachment_unavailable")
    call("read_attachment",dict(chat_id="old",message_id="a"),"no_attachment")
    call("get_message",dict(chat_id="old",message_id="not-found"),"message_not_found")
    call("read_messages",dict(chat_id="not-found"),"chat_not_found")
    call("not-a-tool",{},"unknown_tool")
    for tool,values in [
        ("status",["[1]","{","{}"+" "*16384,dict(extra=True)]),
        ("list_chats",[dict(query="a\x00b"),dict(limit=101),dict(limit=0),dict(limit=1.2),
                       dict(query="💬"*129),dict(cursor="x"*4097),dict(cursor="!")]),
        ("read_messages",[{},dict(chat_id="old",query="X"),dict(chat_id="old",since=7,before=7)]),
        ("get_message",[dict(chat_id="old",message_id="bad\nid"),dict(chat_id="x"*257,message_id="b")]),
        ("search_messages",[{},dict(query=" \t"),dict(query="\u00a0"),dict(query="\u3000"),dict(query="💬"*129),dict(query="a",since="123")]),
        ("read_attachment",[dict(**doc,page=0),dict(**doc,max_chars=32001),
                            dict(**doc,offset=8388609),dict(**doc,path="other")])
    ]:
        for args in values:
            call(tool,args,"invalid_arguments")

    proc = subprocess.Popen([*prefix,"mcp"],cwd=home,env=env,stdin=subprocess.PIPE,
                            stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True)
    received = Queue()

    def collect():
        for line in proc.stdout:
            received.put(json.loads(line))

    threading.Thread(target=collect,daemon=True).start()

    def send(key,method,params):
        request = dict(jsonrpc="2.0",method=method,params=params)
        if key is not None:
            request["id"] = key
        print(json.dumps(request),file=proc.stdin,flush=True)

    try:
        send("init","initialize",dict(protocolVersion="2025-11-25",capabilities={},
                                       clientInfo=dict(name="synthetic",version="1")))
        assert received.get(timeout=12)["result"]["protocolVersion"] == "2025-11-25"
        send(None,"notifications/initialized",{})
        tasks = [("status",{}),("list_chats",dict(query="old")),
                 ("read_messages",dict(chat_id="old")),("get_message",dict(chat_id="old",message_id="a")),
                 ("search_messages",dict(query="10%_")),("read_attachment",doc),
                 ("read_attachment",dict(**doc,max_chars=0))]
        for i,(tool,params) in enumerate(tasks):
            send(str(i),"tools/call",dict(name=tool,arguments=params))
        # Requests may arrive in a different order. Each must be answered once.
        seen = {}
        for _ in tasks:
            event = received.get(timeout=12)
            seen[int(event["id"])] = event["result"]
        assert len(seen)==len(tasks)
        for i in range(6):
            assert not seen[i].get("isError")
            assert seen[i]["structuredContent"]["untrusted_content"] is True
        assert seen[4]["structuredContent"]["messages"][0]["id"]=="a"
        assert seen[5]["structuredContent"]["text"]=="Aé💬語Z"
        assert seen[6]["isError"] and seen[6]["structuredContent"]["error"]["code"]=="invalid_arguments"
        proc.stdin.close()
        assert proc.wait(timeout=10)==0
        assert not proc.stderr.read()
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait()
        proc.stdout.close()
        proc.stderr.close()
        proc.stdin.close()
    assert db.read_bytes()==before and list(db.parent.iterdir())==[db]
    assert not list(home.rglob("session.db"))
    print(f"{count} JSON queries and {len(tasks)} concurrent MCP calls passed on a read-only archive.",flush=True)
