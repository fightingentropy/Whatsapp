"""Offline wire-level checks. Only invoked with a detached fixture and fake DB."""
import base64
from contextlib import contextmanager
import json
from queue import Queue
import sqlite3
import subprocess
import threading

VERSIONS = ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25", "2026-07-28"]
PROTOCOL = "io.modelcontextprotocol/protocolVersion"
CAPS = "io.modelcontextprotocol/clientCapabilities"
META = {PROTOCOL: VERSIONS[-1], CAPS: {}}


def frame(key, method, **params):
    obj = dict(jsonrpc="2.0", method=method, params=params)
    if key is not None:
        obj["id"] = key
    return json.dumps(obj, ensure_ascii=False).encode() + b"\n"


@contextmanager
def connection(prefix, home, env, status=0):
    proc = subprocess.Popen([*prefix, "mcp"], cwd=home, env=env, stdin=subprocess.PIPE,
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    inbox = Queue()

    def collect():
        for line in proc.stdout:
            inbox.put(json.loads(line))

    reader = threading.Thread(target=collect, daemon=True)
    reader.start()

    def send(data):
        proc.stdin.write(data)
        proc.stdin.flush()

    def read():
        item = inbox.get(timeout=12)
        assert item["jsonrpc"] == "2.0"
        return item

    def ask(key, method, **params):
        send(frame(key, method, **params))
        item = read()
        assert item["id"] == key
        return item

    try:
        yield send, read, ask
        proc.stdin.close()
        assert proc.wait(timeout=12) == status
        reader.join(timeout=1)
        assert not reader.is_alive() and inbox.empty()
        expected = b"Whatsapp agent transport closed with an error.\n" if status else b""
        assert proc.stderr.read() == expected
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait()


def exercise(binary, home, env, db):
    prefix = [binary, "--demo", "agent", "--data-dir", db.parent.parent]
    # One synthetic local image, never fetched or read from an app profile.
    pixel = base64.b64decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=")
    path = db.parent.parent / "cache/media/pixel.png"
    path.write_bytes(pixel)
    content = dict(kind="document", file_name="pixel.png", caption="synthetic",
                   media=dict(mime="image/png", size=len(pixel), path=str(path)))
    con = sqlite3.connect(db)
    with con:
        con.execute("""INSERT INTO messages VALUES('old','pixel','fixture@lid','Other',0,101,?,NULL,
                    '[]','[]',0,0,'synthetic')""", (json.dumps(content),))
    con.close()
    before = db.read_bytes()
    catalog = json.loads(subprocess.check_output([*prefix, "tools"], cwd=home, env=env, timeout=12))
    tools = catalog["tools"]
    assert [t["name"] for t in tools] == ["status", "list_chats", "read_messages",
                                           "search_messages", "get_message", "read_attachment"]
    assert all(t["annotations"] == dict(readOnlyHint=True, destructiveHint=False,
                                     idempotentHint=True, openWorldHint=False) for t in tools)
    assert all(t["inputSchema"]["additionalProperties"] is False for t in tools)
    assert tools[2]["inputSchema"]["required"] == ["chat_id"]
    assert "query" not in tools[2]["inputSchema"]["properties"]
    assert tools[3]["inputSchema"]["required"] == ["query"]

    with connection(prefix, home, env) as (send, read, ask):
        info = ask("intro", "server/discover", _meta=META)["result"]
        assert info["resultType"] == "complete" and info["supportedVersions"] == VERSIONS
        assert info["instructions"] == catalog["instructions"]
        assert info["capabilities"] == {"tools": {}} and info["cacheScope"] == "private"
        assert info["_meta"]["io.modelcontextprotocol/serverInfo"]["name"] == "whatsapp"
        assert ask(1, "tools/list", _meta=META)["result"] == dict(resultType="complete", tools=tools)
        assert ask(2, "tools/list")["error"]["code"] == -32602
        assert ask(3, "tools/list", _meta={PROTOCOL: "invalid", CAPS: {}})["error"]["code"] == -32022
        assert ask(4, "ping", _meta=META)["error"]["code"] == -32601
        malformed = {PROTOCOL: VERSIONS[-1], CAPS: {"roots": {"listChanged": 1}}}
        assert ask(6, "tools/list", _meta=malformed)["error"]["code"] == -32602
        legacy = {PROTOCOL: VERSIONS[0], CAPS: {}}
        assert ask(7, "server/discover", _meta=legacy)["result"] == info
        result = ask(5, "tools/call", name="read_attachment", _meta=META,
                     arguments=dict(chat_id="old", message_id="pixel"))["result"]
        assert result["resultType"] == "complete" and not result["isError"]
        text, image = result["content"]
        assert json.loads(text["text"]) == result["structuredContent"]
        assert text["text"] == json.dumps(result["structuredContent"], ensure_ascii=False,
                                           separators=(",", ":"), sort_keys=True)
        # Keep the human-readable JSON stable as well as the typed response.
        for number, (name, args) in enumerate((
            ("list_chats", {}), ("read_messages", {"chat_id": "old"}),
            ("get_message", {"chat_id": "old", "message_id": "a"}),
            ("search_messages", {"query": "pencil"}),
        ), 20):
            record = ask(number, "tools/call", name=name, _meta=META, arguments=args)["result"]
            assert not record["isError"]
            assert record["content"][0]["text"] == json.dumps(
                record["structuredContent"], ensure_ascii=False, separators=(",", ":"), sort_keys=True)
        assert image["type"] == "image" and image["mimeType"] == "image/png"
        assert base64.b64decode(image["data"], validate=True) == pixel

    with connection(prefix, home, env, status=1) as (_, _, ask):
        assert ask("pre-init", "tools/list")["error"]["code"] == -32602

    with connection(prefix, home, env) as (send, read, ask):
        assert ask(-(2**63), "ping")["result"] == {}
        init = dict(protocolVersion="future", capabilities={}, clientInfo=dict(name="offline", version="1"))
        assert ask(2**63 - 1, "initialize", **init)["result"]["protocolVersion"] == VERSIONS[-2]
        send(frame(None, "notifications/initialized"))
        malformed = dict(init, clientInfo=dict(name="offline", version="1", icons=[{}]))
        assert ask(9, "initialize", **malformed)["error"]["code"] == -32601
        send(b"bad input\n[]\n")
        assert read() == dict(jsonrpc="2.0", error=dict(code=-32600, message="Invalid request"))
        # BOM, CRLF and split UTF-8 within a string ID. The receiver must
        # preserve the partial frame while waiting for the rest of the line.
        key = 'a"\\\n💬'
        wire = b"\xef\xbb\xbf" + frame(key, "ping").rstrip() + b"\r\n"
        split = wire.index(b"\xf0") + 2
        send(wire[:split])
        send(wire[split:])
        assert read()["id"] == key
        # Metadata can legitimately exceed the argument budget. Exercise a
        # valid frame spanning more than 1 MiB and then a short frame.
        padding = {"fixture": "x" * (1024 * 1024 + 4097)}
        large = ask(10, "tools/call", name="status", _meta=padding)["result"]
        assert not large["isError"] and large["structuredContent"]["untrusted_content"] is True
        assert ask(11, "tools/list")["result"]["tools"] == tools
        assert ask(12, "tools/call", arguments=[])["error"]["code"] == -32601
        assert ask(13, "unknown")["error"]["code"] == -32601
        huge = ask(14, "tools/call", name="status", arguments={"extra": "a" * 16384})["result"]
        assert huge["structuredContent"]["error"]["code"] == "invalid_arguments"
        # Hold a synthetic SQLite lock to make both in-flight and waiting
        # cancellation deterministic. A different ID type stays live.
        con = sqlite3.connect(db)
        try:
            con.execute("BEGIN EXCLUSIVE")
            send(frame(88, "tools/call", name="list_chats")
                 + frame(89, "tools/call", name="list_chats")
                 + frame("88", "tools/call", name="list_chats")
                 + frame(None, "notifications/cancelled", requestId=88)
                 + frame(None, "notifications/cancelled", requestId=89)
                 + frame("still responsive", "ping"))
            assert read()["id"] == "still responsive"
        finally:
            con.rollback()
            con.close()
        item = read()
        assert item["id"] == "88" and not item["result"]["isError"]
        # More than two queue lengths. No IDs are lost on backpressure.
        keys = [i if i % 2 else str(i) for i in range(70)]
        send(b"".join(frame(i, "tools/call", name="status") for i in keys))
        replies = [read() for _ in keys]
        assert {r["id"] for r in replies} == set(keys)
        for r in replies:
            result = r["result"]
            assert not result["isError"] and result["structuredContent"]["untrusted_content"] is True
            assert result["content"][0]["text"] == json.dumps(
                result["structuredContent"], ensure_ascii=False, separators=(",", ":"), sort_keys=True)
    assert db.read_bytes() == before and list(db.parent.iterdir()) == [db]
    assert not list(home.rglob("session.db"))
    print("MCP discovery, inline metadata, schemas, errors, image, cancellation and 70 queued calls passed.",
          flush=True)
