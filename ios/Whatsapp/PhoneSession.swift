import Foundation
import UniformTypeIdentifiers
import UIKit

typealias PhoneFields = [String: Any]
extension Dictionary where Key == String, Value == Any {
    func text(_ key: String) -> String { self[key] as? String ?? "" }
    func flag(_ key: String) -> Bool { self[key] as? Bool ?? false }
    func number(_ key: String) -> Int64 { (self[key] as? NSNumber)?.int64Value ?? 0 }
}

/// Native I/O for the Blood core. Keep protocol tokens and pending plaintext
/// in memory until an acknowledgement confirms the message is not timed.
final class PhoneSession {
    let root: URL
    var archive: PhoneArchive?
    var events: [CoreEvent] = []
    var online = false
    private var active = false
    private var code: String?
    private var qr: String?
    private var stopping = false
    private var caughtUpAfter: Date?
    var pendingPages: [(String, PhoneFields)] = []
    private var device: URL { root.appendingPathComponent("linked.sqlite3") }
    struct Pending { let chat: String; let request: String; let text: String; let quote: Message.Quote?; var temporary: URL? = nil }
    var outgoing: [String: Pending] = [:]
    var downloads: [String: (chat: String, id: String, url: URL)] = [:]
    var portraits: [String: (full: Bool, expires: Date)] = [:]

    init(root: URL) { self.root = root }

    func start() throws {
        try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: root.path)
        connect()
    }

    private func connect() {
        online = false
        qr = nil
        code = nil
        active = linkPhone(device.path) == 1
        events.append(CoreEvent(type: "link", status: active ? "connecting" : "failed"))
    }

    private func restore() {
        guard let archive else { return }
        events.append(CoreEvent(type: "me", id: archive.account))
        events.append(CoreEvent(type: "chats", chats: Array(archive.chats.values)))
        for (lid, phone) in archive.aliases { events.append(CoreEvent(type: "merged", from: lid, into: phone)) }
        let people = archive.chats.values.filter { $0.kind == "direct" }.map { CoreEvent.Contact(id: $0.id, name: $0.name) }
        events.append(CoreEvent(type: "contacts", contacts: people))
    }

    func close() throws {
        // Freeze publishers before the last drain so a buffered acknowledgement
        // or logout cannot disappear between a poll and releasing the handle.
        stopping = true
        defer {
            if active { DeskStop(); active = false }
            online = false
            stopping = false
        }
        if active {
            DeskQuiesce()
            while try poll() {}
        }
        if outgoing.values.contains(where: { $0.request.isEmpty }) {
            events.append(CoreEvent(type: "error", detail: "Sending was interrupted. Check the chat before retrying."))
        }
        for job in downloads.values {
            events.append(CoreEvent(type: "media", detail: "Download interrupted.", id: job.id, chat: job.chat))
        }
        for (_, pending) in outgoing where !pending.request.isEmpty {
            events.append(CoreEvent(type: "attachment", detail: "Interrupted. Check the chat before retrying.", id: pending.request, chat: pending.chat))
        }
        for job in outgoing.values { if let temp = job.temporary { try? FileManager.default.removeItem(at: temp) } }
        outgoing.removeAll()
        pendingPages.removeAll()
        downloads.removeAll()
        portraits.removeAll()
    }

    func flush() throws {
        if let archive { events.insert(contentsOf: try archive.flush(), at: 0) }
    }

    func poll() throws -> Bool {
        guard active else { return false }
        var batch: [PhoneFields] = []
        while batch.count < 160, let pointer = DeskEvent() {
            defer { free(pointer) }
            let raw = Data(bytes: pointer, count: strlen(pointer))
            guard let object = try JSONSerialization.jsonObject(with: raw) as? PhoneFields else { throw CocoaError(.coderInvalidValue) }
            batch.append(object)
        }
        if !batch.isEmpty { try ingest(batch) }
        if online && !stopping {
            try pollPortraits()
            if let deadline = caughtUpAfter {
                if !batch.isEmpty { caughtUpAfter = Date().addingTimeInterval(2) }
                else if Date() >= deadline {
                    events.append(CoreEvent(type: "caught_up"))
                    caughtUpAfter = nil
                }
            }
        }
        return batch.count == 160
    }

    func ingest(_ batch: [PhoneFields]) throws {
        var transaction: PhoneArchive?
        func commit() throws {
            guard let db = transaction else { return }
            events.append(contentsOf: try db.flush())
            try db.execute("COMMIT")
            transaction = nil
        }
        defer { try? transaction?.execute("ROLLBACK") }
        for record in batch {
            let kind = record.text("kind")
            switch kind {
            case "qr", "phone":
                try commit()
                if archive != nil { forgetAccount() }
                if kind == "qr" { qr = record.text("code") } else { code = record.text("code") }
                events.append(CoreEvent(type: "link", status: "unlinked", qr: qr, code: code))
            case "phone_failed":
                events.append(CoreEvent(type: "error", detail: "Could not create a linking code. Check the number and try again."))
            case "account", "connected":
                try commit()
                let account = record.text("chat")
                if archive?.account != account {
                    if archive != nil { forgetAccount() }
                    archive = try PhoneArchive(root: root, account: account)
                    restore()
                    let pages = pendingPages
                    pendingPages.removeAll()
                    for (owner, page) in pages where owner == account { _ = try command(page) }
                }
                if kind == "account" { continue }
                guard let archive else { throw CocoaError(.fileReadUnknown) }
                for row in try archive.rows("timers") {
                    _ = request("timer", row[0], account, row[1])
                }
                online = true
                code = nil
                qr = nil
                events.append(CoreEvent(type: "me", id: account, name: record["name"] as? String))
                events.append(CoreEvent(type: "link", status: "connected"))
                caughtUpAfter = Date().addingTimeInterval(2)
            case "loggedout":
                try commit()
                forgetAccount()
                if !stopping {
                    try close()
                    connect()
                }
            case "disconnected":
                online = false
                events.append(CoreEvent(type: "link", status: "disconnected"))
            case "error", "expired", "storage":
                online = false
                events.append(CoreEvent(type: "link", status: "failed", detail: kind == "expired"
                    ? "The link expired. Reconnect for a fresh code." : "Could not connect. Try again."))
            default:
                guard let archive else { continue }
                if transaction == nil { try archive.execute("BEGIN IMMEDIATE"); transaction = archive }
                try handle(record, db: archive)
            }
        }
        try commit()
    }

    private func forgetAccount() {
        archive = nil
        online = false
        for job in outgoing.values { if let temp = job.temporary { try? FileManager.default.removeItem(at: temp) } }
        outgoing.removeAll()
        downloads.removeAll()
        pendingPages.removeAll()
        portraits.removeAll()
        events.append(CoreEvent(type: "link", status: "logged_out"))
    }

    static func take(_ pointer: UnsafeMutablePointer<CChar>?) -> String? {
        guard let pointer else { return nil }
        defer { free(pointer) }
        return String(validatingUTF8: pointer)
    }

    func request(_ op: String, _ chat: String, _ body: String = "", _ id: String = "") -> String? {
        guard active, ![chat, body, id].contains(where: { $0.utf8.contains(0) }) else { return nil }
        return Self.take(requestPhone(op, chat, body, id))
    }

    func reconnect() throws {
        try close()
        connect()
    }
}
