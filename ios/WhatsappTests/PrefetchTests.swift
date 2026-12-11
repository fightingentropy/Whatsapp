import XCTest
@testable import Whatsapp

@MainActor
final class PrefetchTests: XCTestCase {
    private func fixture() -> (ChatStore, RecordingEngine) {
        let engine = RecordingEngine()
        let store = ChatStore(defaults: isolatedDefaults(), engine: engine)
        store.activate()
        return (store, engine)
    }

    func testPrefetchWaitsForMutationAfterEmptyPageAndBacksOffAfterFailure() {
        let (store, engine) = fixture()
        let id = "empty@g.us"
        let chat = Chat(id: id, name: "Empty", kind: "group", timestamp: 1, unread: 0,
                        archived: false, pinned: false, readOnly: false, preview: "")
        store.apply([CoreEvent(type: "chats", chats: [chat])])
        XCTAssertEqual(engine.types, ["load"])
        store.apply([CoreEvent(type: "messages", chat: id, messages: [], complete: true, requested: true)])
        store.prefetchRecentChats()
        XCTAssertNil(store.prefetchWork)
        XCTAssertEqual(engine.types, ["load"])
        store.apply([CoreEvent(type: "messages", chat: id, messages: [])])
        store.prefetchRecentChats()
        XCTAssertEqual(engine.types, ["load", "load"])
        store.apply([CoreEvent(type: "load_failed", chat: id)])
        store.prefetchRecentChats()
        XCTAssertEqual(engine.commands.count, 2)
        store.open(id)
        XCTAssertEqual(engine.loads, 3)
    }

    func testBackgroundClipsShareSlotsAndHaveAPerRefreshAllowance() {
        let (store, engine) = fixture()
        store.foreground = false
        for i in 0..<40 {
            var message = ChatStore.sampleMessage(id: "m\(i)", chat: "a@lid", text: "", fromMe: false, time: 1)
            message.clip = "fixture-\(i)"
            message.clipSite = i.isMultiple(of: 2) ? "facebook" : "tiktok"
            store.prefetchInBackground(message)
            store.prefetchInBackground(message)
        }
        XCTAssertEqual(engine.types, ["clip", "clip"])
        XCTAssertTrue(engine.commands.allSatisfy { $0["background"] as? Bool == true })
        XCTAssertEqual(store.backgroundQueue.count, 2)
        XCTAssertEqual(store.backgroundBytes, ChatStore.backgroundByteLimit)
        for i in 0..<4 {
            XCTAssertFalse(store.backgroundWorkDone)
            store.apply([CoreEvent(type: "clip", link: "fixture-\(i)", video: true)])
            XCTAssertLessThanOrEqual(store.backgroundDownloads.count, 2)
        }
        XCTAssertEqual(engine.commands.count, 4)
        XCTAssertTrue(store.backgroundWorkDone)
        store.activate()
        store.loadClip("fixture-0")
        XCTAssertEqual(engine.commands.count, 5, "Foreground can retry without the background limit")
    }

    func testPlayDuringBackgroundFetchRetriesOnceInForeground() {
        let (store, engine) = fixture()
        store.foreground = false
        var message = ChatStore.sampleMessage(id: "id", chat: "chat@lid", text: "", fromMe: false, time: 1)
        message.clip = "fixture"; message.clipSite = "tiktok"
        store.prefetchInBackground(message)
        store.activate()
        store.selectedChat = message.chat
        store.messages = [message]
        store.pendingClipPlay = (message.chat, message.id, "fixture")
        let failed = CoreEvent(type: "clip", link: "fixture", video: true)
        store.apply([failed])
        XCTAssertEqual(engine.types, ["clip", "clip"])
        XCTAssertEqual(engine.commands.compactMap { $0["background"] as? Bool }, [true, false])
        XCTAssertTrue(store.backgroundDownloads.isEmpty)
        XCTAssertEqual(store.activeClips.count, 1)
        store.apply([failed])
        XCTAssertEqual(engine.commands.count, 2)
        XCTAssertTrue(store.backgroundWorkDone)
        XCTAssertNil(store.pendingClipPlay)
    }

    func testBackgroundMediaSharesClipSlotsAndReleasesRejectedWork() {
        let (store, engine) = fixture()
        store.foreground = false
        var photo = Message(id: "a", chat: "chat@lid", sender: "sender", senderName: nil,
            fromMe: false, timestamp: 1, kind: "image", text: "", status: "read", edited: false,
            mediaPath: nil, hasMedia: true, mediaState: "idle", mediaError: nil, quote: nil, reactions: [])
        store.prefetchInBackground(photo)
        XCTAssertTrue(engine.commands.isEmpty, "Unknown sizes wait for foreground")
        photo.content = .init(kind: "image", media: .init(mime: "image/jpeg", size: 100, width: nil, height: nil))
        store.prefetchInBackground(photo)
        var clip = ChatStore.sampleMessage(id: "b", chat: photo.chat, text: "", fromMe: false, time: 1)
        clip.clip = "fixture"; clip.clipSite = "tiktok"
        store.prefetchInBackground(clip)
        photo.chat = "other@lid"
        store.prefetchInBackground(photo)
        XCTAssertEqual(engine.types, ["download", "clip"])
        engine.accept = false
        store.apply([CoreEvent(type: "media", id: "a", chat: "chat@lid")])
        XCTAssertEqual(engine.types, ["download", "clip", "download"])
        XCTAssertEqual(store.backgroundDownloads.count, 1)
        store.forgetEngineWork()
        XCTAssertTrue(store.backgroundWorkDone)
        XCTAssertEqual(store.backgroundBytes, 0)
    }
}
