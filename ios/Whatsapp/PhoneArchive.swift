import Foundation
import SQLite3

/// The native boundary owns memory and SQLite handles. Blood selects each
/// operation, decides what survives replay, and supplies the indexed queries.
enum PhoneCore {
    enum Action: UInt64 {
        case reconnect = 1, presence, pair, search, unlink, stickers, saveSticker, forgetSticker
        case load = 10, around, newer, read, forget, ensure, newContact, saveContact
        case send = 20, reply, edit, delete, react, forward, setting, mute, compose, played
        case older = 30, download, attachment, voice, avatar, retry, sticker, gif
    }

    static func address(_ jid: String) -> UInt64 {
        wa_address(Array(jid.utf8) + [0], jid.utf8.count)
    }

    static func action(_ name: String, chat: String, account: Bool, online: Bool, quote: Bool, everyone: Bool) -> Action? {
        let flags: UInt64 = (account ? 1 : 0) | (online ? 2 : 0) | (quote ? 4 : 0) | (everyone ? 8 : 0)
        return Action(rawValue: wa_dispatch(Array(name.utf8) + [0], name.utf8.count,
                                            Array(chat.utf8) + [0], chat.utf8.count, flags))
    }

    static func receive(_ kind: String, previous: Message?, removed: Bool, history: Bool, own: Bool, timed: Bool) -> UInt64 {
        var flags: UInt64 = (previous != nil ? 1 : 0) | (previous?.status == "pending" ? 2 : 0)
        if removed || previous?.kind == "revoked" { flags |= 4 }
        if history { flags |= 8 }
        if own { flags |= 16 }
        if timed { flags |= 32 }
        return wa_receive(Array(kind.utf8) + [0], kind.utf8.count, flags)
    }

    static func delivery(_ previous: String, _ value: String, receipt: Bool = false) -> String {
        let level = wa_delivery(Array(previous.utf8) + [0], previous.utf8.count,
                                Array(value.utf8) + [0], value.utf8.count, receipt ? 1 : 0)
        return ["pending", "failed", "sent", "delivered", "read", "played"][Int(level)]
    }

    static func mutation(_ operation: String, _ message: Message, sameAuthor: Bool, local: Bool) -> UInt64 {
        let flags: UInt64 = (message.fromMe ? 1 : 0) | (local ? 2 : 0) | (sameAuthor ? 4 : 0)
        let age = max(0, Date().timeIntervalSince1970 - message.timestamp)
        return wa_mutation(Array(operation.utf8) + [0], operation.utf8.count,
                           Array(message.kind.utf8) + [0], message.kind.utf8.count, flags, UInt64(age))
    }

    static func query(_ key: String) throws -> String {
        var result = [UInt8](repeating: 0, count: 4096)
        let length = wa_sql(Array(key.utf8), key.utf8.count, &result, 4096)
        guard length > 0, length < result.count else { throw CocoaError(.coderInvalidValue) }
        return String(decoding: result.prefix(Int(length)), as: UTF8.self)
    }
}

struct PhoneRow: Codable {
    var value: Message
    var media: String?
    var reactions: [String: Int64] = [:]
}

/// Single writer on the engine queue. Each account has its own database.
/// The previous app's device and message files are never opened or changed.
final class PhoneArchive {
    let account: String
    let root: URL
    private let db: OpaquePointer
    private var statements: [String: OpaquePointer] = [:]
    private let decoder = JSONDecoder()
    private let encoder = JSONEncoder()
    var chats: [String: Chat] = [:]
    var aliases: [String: String] = [:]
    var updates = Set<String>()

    init(root: URL, account: String) throws {
        guard account.hasSuffix("@s.whatsapp.net"), PhoneCore.address(account) == 1 else {
            throw CocoaError(.coderInvalidValue)
        }
        self.account = account
        self.root = root.appendingPathComponent("accounts").appendingPathComponent(account, isDirectory: true)
        try FileManager.default.createDirectory(at: self.root, withIntermediateDirectories: true,
            attributes: [.posixPermissions: 0o700, .protectionKey: FileProtectionType.completeUntilFirstUserAuthentication])
        var handle: OpaquePointer?
        let options = SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE | SQLITE_OPEN_NOFOLLOW
        guard sqlite3_open_v2(self.root.appendingPathComponent("archive.sqlite3").path, &handle, options, nil) == SQLITE_OK,
              let handle else {
            sqlite3_close(handle)
            throw CocoaError(.fileWriteUnknown)
        }
        db = handle
        try execute(PhoneCore.query("schema"))
        for fields in try rows("aliases") { aliases[fields[0]] = fields[1] }
        for fields in try rows("threads") {
            let chat = try decoder.decode(Chat.self, from: Data(fields[0].utf8))
            chats[chat.id] = chat
        }
    }

    deinit {
        for statement in statements.values { sqlite3_finalize(statement) }
        sqlite3_close(db)
    }

    func execute(_ sql: String) throws {
        guard sqlite3_exec(db, sql, nil, nil, nil) == SQLITE_OK else { throw CocoaError(.fileWriteUnknown) }
    }

    @discardableResult
    func rows(_ key: String, _ arguments: [String] = []) throws -> [[String]] {
        let statement: OpaquePointer
        if let cached = statements[key] { statement = cached }
        else {
            var compiled: OpaquePointer?
            guard sqlite3_prepare_v2(db, try PhoneCore.query(key), -1, &compiled, nil) == SQLITE_OK,
                  let compiled else { throw CocoaError(.fileReadCorruptFile) }
            statements[key] = compiled
            statement = compiled
        }
        defer { sqlite3_reset(statement); sqlite3_clear_bindings(statement) }
        guard sqlite3_bind_parameter_count(statement) == arguments.count else { throw CocoaError(.coderInvalidValue) }
        for (i, argument) in arguments.enumerated() {
            let transient = unsafeBitCast(-1, to: sqlite3_destructor_type.self)
            guard sqlite3_bind_text(statement, Int32(i + 1), argument, Int32(argument.utf8.count), transient) == SQLITE_OK
                else { throw CocoaError(.fileWriteUnknown) }
        }
        var result: [[String]] = []
        while true {
            switch sqlite3_step(statement) {
            case SQLITE_DONE: return result
            case SQLITE_ROW:
                result.append((0..<sqlite3_column_count(statement)).map { index in
                    String(cString: sqlite3_column_text(statement, index))
                })
            default: throw CocoaError(.fileReadCorruptFile)
            }
        }
    }

    func canonical(_ jid: String) -> String { aliases[jid] ?? jid }

    func chat(_ jid: String) -> Chat {
        let group = PhoneCore.address(jid) == 2
        let name = jid.hasSuffix("@s.whatsapp.net") ? "+" + jid.prefix(while: { $0 != "@" }) : jid
        return chats[jid] ?? Chat(id: jid, name: String(name), kind: group ? "group" : "direct",
            timestamp: 0, unread: 0, archived: false, pinned: false, readOnly: false, preview: "")
    }

    func update(_ chat: Chat) {
        chats[chat.id] = chat
        updates.insert(chat.id)
    }

    func flush() throws -> [CoreEvent] {
        let changed = updates.compactMap { chats[$0] }
        for chat in changed {
            try rows("thread", [chat.id, String(decoding: encoder.encode(chat), as: UTF8.self)])
        }
        updates.removeAll(keepingCapacity: true)
        return changed.isEmpty ? [] : [CoreEvent(type: "chats", chats: changed)]
    }

    func items(_ key: String, _ arguments: [String]) throws -> [PhoneRow] {
        try rows(key, arguments).map {
            var row = try decoder.decode(PhoneRow.self, from: Data($0[0].utf8))
            row.value.chat = canonical(row.value.chat)
            if let path = row.value.mediaPath {
                let relative = URL(fileURLWithPath: path).lastPathComponent
                let url = root.appendingPathComponent("media").appendingPathComponent(relative)
                row.value.mediaPath = CachedMedia.readableFile(url, root: root)?.path
            }
            return row
        }
    }

    func get(_ chat: String, _ id: String) throws -> PhoneRow? { try items("get", [chat, id]).first }

    func put(_ row: PhoneRow) throws {
        let m = row.value
        try rows("put", [m.chat, m.id, String(Int64(m.timestamp)), m.text, String(decoding: encoder.encode(row), as: UTF8.self)])
    }

    func page(_ chat: String, cursor: [Any]? = nil, newer: Bool = false, limit: Int = 80) throws -> [Message] {
        let timestamp = (cursor?.first as? NSNumber)?.int64Value ?? Int64.max
        let id = cursor?.last as? String ?? ""
        let values = try items(newer ? "after" : "before", [chat, String(timestamp), id, String(limit)]).map(\.value)
        return newer ? values : values.reversed()
    }

    func preview(_ chat: String) throws {
        var current = self.chat(chat)
        let latest = try page(chat, limit: 1).last
        current.timestamp = latest?.timestamp ?? 0
        current.preview = latest?.text ?? ""
        update(current)
    }
}
