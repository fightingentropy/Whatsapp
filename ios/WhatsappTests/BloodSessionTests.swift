import XCTest
import AVFAudio
@testable import Whatsapp

/// Exercise the actual generated C ABI and SQLite archive. Never call
/// PhoneSession.start() here, so no device is created or connected.
final class BloodSessionTests: XCTestCase {
    private let account = "15551111111@s.whatsapp.net"
    private let chat = "15552222222@s.whatsapp.net"

    private func session() throws -> PhoneSession {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        addTeardownBlock { try FileManager.default.removeItem(at: root) }
        let engine = PhoneSession(root: root)
        try engine.ingest([["kind": "connected", "chat": account]])
        engine.events.removeAll()
        return engine
    }

    private func row(_ id: String, body: String = "hello", epoch: Int = 100) -> PhoneFields {
        ["kind": "message", "id": id, "chat": chat, "sender": chat, "epoch": epoch, "body": body]
    }

    func testRoutingAndDelivery() throws {
        XCTAssertEqual(PhoneCore.address(chat), 1)
        XCTAssertEqual(PhoneCore.address("123-456@g.us"), 2)
        for bad in ["@lid", "1-2@lid", "123@lid@lid", "../me@s.whatsapp.net", "0-@g.us"] {
            XCTAssertEqual(PhoneCore.address(bad), 0)
        }
        XCTAssertEqual(PhoneCore.action("send", chat: chat, account: true, online: true, quote: true, everyone: false), .reply)
        XCTAssertNil(PhoneCore.action("send", chat: chat, account: true, online: false, quote: false, everyone: false))
        XCTAssertEqual(PhoneCore.delivery("read", "failed"), "read")
        XCTAssertEqual(PhoneCore.delivery("sent", "", receipt: true), "delivered")
        XCTAssertEqual(PhoneCore.delivery("delivered", "played"), "played")
        XCTAssertThrowsError(try PhoneCore.query("not-a-query"))
    }

    func testReplayDeletionAndPrivacy() throws {
        let session = try session()
        let db = try XCTUnwrap(session.archive)
        let message = row("m")
        var restricted = row("private", body: "never persist")
        restricted["type"] = "once"
        restricted["media"] = "private token"
        restricted["quote"] = "never persist"
        restricted["quote_id"] = "private"
        var timed = restricted
        timed["id"] = "timed"
        timed["type"] = "image"
        timed["timed"] = true
        try session.ingest([message, message, restricted, timed])
        XCTAssertEqual(session.events.filter { $0.type == "incoming" }.count, 1)
        XCTAssertEqual(try db.get(chat, "private")?.value.kind, "once")
        XCTAssertEqual(try db.get(chat, "timed")?.value.kind, "ephemeral")
        XCTAssertNil(try db.get(chat, "private")?.media)
        XCTAssertNil(try db.get(chat, "private")?.value.quote)
        XCTAssertTrue(try db.items("search", ["never persist"]).isEmpty)
        var edit = row("m", body: "updated")
        edit["kind"] = "edit"
        try session.ingest([edit, message])
        XCTAssertEqual(try db.get(chat, "m")?.value.text, "updated")
        XCTAssertTrue(try session.command(["type": "delete", "id": "m", "chat": chat, "everyone": false]))
        try session.ingest([message])
        XCTAssertNil(try db.get(chat, "m"))
    }

    func testCursorOrderAndAccountIsolation() throws {
        let session = try session()
        let db = try XCTUnwrap(session.archive)
        try session.ingest((0..<96).map { row(String(format: "%03d", $0), body: "Can't break SQL ?") })
        XCTAssertEqual(try db.page(chat).first?.id, "016")
        XCTAssertEqual(try db.page(chat, cursor: [100, "016"]).last?.id, "015")
        XCTAssertEqual(try db.page(chat, cursor: [100, "016"], newer: true).first?.id, "017")
        XCTAssertEqual(try db.items("search", ["'t break"]).count, 96)
        XCTAssertTrue(try session.command(["type": "around", "chat": chat, "id": "045"]))
        XCTAssertEqual(session.events.last?.messages?[40].id, "045")
        let separate = try PhoneArchive(root: session.root, account: "15553333333@s.whatsapp.net")
        XCTAssertTrue(try separate.page(chat).isEmpty)
        let reopened = try PhoneArchive(root: session.root, account: account)
        XCTAssertEqual(try reopened.page(chat).last?.id, "095")
        XCTAssertThrowsError(try PhoneArchive(root: session.root, account: "../invalid@s.whatsapp.net"))
    }

    func testVerifiedAliasAndReactionOrdering() throws {
        let session = try session()
        let db = try XCTUnwrap(session.archive)
        let lid = "456@lid"
        var m = row("m")
        m["chat"] = lid
        m["sender"] = lid
        var reaction = row("m", body: "🪶")
        reaction["kind"] = "reaction"
        reaction["reaction_ms"] = 1000
        var older = reaction
        older["reaction_ms"] = 900
        older["body"] = "🪴"
        try session.ingest([m, ["kind": "identity", "chat": lid, "phone": chat], reaction, older])
        XCTAssertEqual(try db.get(chat, "m")?.value.reactions, ["🪶"])
        XCTAssertEqual(try db.get(chat, "m")?.value.chat, chat)
        XCTAssertEqual(db.canonical(lid), chat)
    }
    func testMergeRespectsTombstonesRevocationAndNewerTimer() throws {
        let session = try session()
        let db = try XCTUnwrap(session.archive)
        let lid = "456@lid"
        let local = row("forgotten")
        let revoked = row("deleted")
        let copy = row("duplicate")
        let original = [local, revoked, copy]
        let alternate: [PhoneFields] = original.map { event in
            var saved = event
            saved["chat"] = lid
            saved["sender"] = lid
            return saved
        }
        try session.ingest(original + alternate)
        XCTAssertTrue(try session.command(["type": "delete", "chat": lid, "id": "forgotten"]))
        try session.ingest([
            ["kind": "delete", "chat": lid, "sender": lid, "id": "deleted"],
            ["kind": "timer", "chat": lid, "epoch": 99, "seconds": 600],
            ["kind": "timer", "chat": chat, "epoch": 97, "seconds": 60],
            ["kind": "identity", "chat": lid, "phone": chat],
            local, revoked
        ])
        XCTAssertNil(try db.get(chat, "forgotten"))
        XCTAssertEqual(try db.get(chat, "deleted")?.value.kind, "revoked")
        XCTAssertTrue(try db.page(lid).isEmpty)
        XCTAssertEqual(try db.items("search", ["hello"]).count, 1)
        XCTAssertEqual(try db.rows("timers"), [[chat, "600:99"]])
    }

    func testAccountBoundCommandsAndLateLogout() throws {
        let session = try session()
        let other = "15559999999@s.whatsapp.net"
        try session.ingest([row("m")])
        XCTAssertFalse(try session.submit(["type": "delete", "chat": chat, "id": "m"], owner: other))
        XCTAssertNotNil(try session.archive?.get(chat, "m"))
        try session.ingest([["kind": "account", "chat": other]])
        XCTAssertEqual(session.archive?.account, other)
        XCTAssertNil(try session.archive?.get(chat, "m"))
        XCTAssertTrue(session.events.filter(CoreEngine.survivesStop).contains { $0.status == "logged_out" })
        XCTAssertFalse(try session.submit(["type": "delete", "chat": chat, "id": "m"], owner: account))
    }

    func testPendingPageWaitsForVerifiedAccount() throws {
        let previous = try session()
        try previous.ingest([row("m")])
        let restarted = PhoneSession(root: previous.root)
        XCTAssertTrue(try restarted.submit(["type": "load", "chat": chat], owner: account))
        XCTAssertTrue(restarted.events.isEmpty)
        try restarted.ingest([["kind": "account", "chat": account]])
        XCTAssertEqual(restarted.events.last?.messages?.first?.id, "m")
        XCTAssertFalse(restarted.online)
    }

    func testNativeVoiceEncodingAndOfflinePlaybackReadiness() throws {
        let samples = [Int16](repeating: 0, count: 48_000)
        XCTAssertNil(phoneVoiceData(samples, 1))
        let note = try XCTUnwrap(phoneVoiceData(samples, UInt32(samples.count)))
        XCTAssertTrue(note.starts(with: "OggS".utf8))
        let location = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString + ".ogg")
        defer { try? FileManager.default.removeItem(at: location) }
        try note.write(to: location)
        let player = try AVAudioPlayer(contentsOf: location)
        XCTAssertGreaterThan(player.duration, 0.9)
    }

    func testGifHostBoundary() {
        XCTAssertNotNil(Giphy.media("https://media3.giphy.com/media/id/preview.mp4"))
        for invalid in ["http://media.giphy.com/file", "https://badgiphy.com/file",
                        "https://media.giphy.com.example.org/file", "https://a@example.giphy.com/file",
                        "file:///private/file"] {
            XCTAssertNil(Giphy.media(invalid))
        }
    }

    func testAccountDraftPathsAreIndependent() async throws {
        let session = try session()
        let active = DraftStorage(root: session.root, account: account)
        let other = DraftStorage(root: session.root, account: "15554444444@s.whatsapp.net")
        let written = expectation(description: "saved")
        active.save(DraftSnapshot(texts: [chat: "draft"])) { success in
            XCTAssertTrue(success)
            written.fulfill()
        }
        await fulfillment(of: [written])
        XCTAssertEqual(try active.load().texts[chat], "draft")
        XCTAssertTrue(try other.load().texts.isEmpty)
        XCTAssertTrue(try DraftStorage(root: session.root).load().texts.isEmpty)
    }
}
