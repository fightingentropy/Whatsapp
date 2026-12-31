import Foundation
import UniformTypeIdentifiers

extension PhoneSession {
    private func fields(_ parts: [String]) throws -> String {
        String(decoding: try JSONEncoder().encode(parts), as: UTF8.self)
    }

    private func reference(_ row: Message, db: PhoneArchive, body: String = "", reply: Bool = false) throws -> String {
        try fields([db.account, row.fromMe ? db.account : row.sender, row.fromMe ? "1" : "0", body,
                    reply ? (row.text.isEmpty ? row.kind : String(row.text.prefix(512))) : ""])
    }

    private func quote(_ m: Message) -> Message.Quote {
        Message.Quote(id: m.id, sender: m.sender, text: String(m.text.prefix(512)), senderName: m.senderName)
    }

    func submit(_ input: PhoneFields, owner: String?) throws -> Bool {
        let type = input.text("type")
        if ["pair", "reconnect", "presence"].contains(type) { return try command(input) }
        guard let owner else { return false }
        if archive == nil && ["load", "around", "newer"].contains(type) {
            guard pendingPages.count < 32 else { return false }
            pendingPages.append((owner, input))
            return true
        }
        guard owner == archive?.account else { return false }
        return try command(input)
    }

    func command(_ input: PhoneFields) throws -> Bool {
        let type = input.text("type")
        let id = input.text("id")
        let quoted = input.text("quoting")
        let messageID = input.text("message")
        let text = input.text("text")
        let phone = input.text("phone")
        let target = type == "new_contact" ? phone + "@s.whatsapp.net" :
            (input["chat"] as? String ?? id)
        let chat = archive?.canonical(target) ?? target
        guard !input.values.contains(where: { ($0 as? String)?.utf8.contains(0) == true }),
              let op = PhoneCore.action(type, chat: chat, account: archive != nil, online: online,
                                         quote: !quoted.isEmpty, everyone: input.flag("everyone"))
        else { return false }
        switch op {
        case .reconnect: try reconnect(); return true
        case .pair: return pairPhone(phone) == 1
        case .presence: return true // Lifecycle only. Never broadcast availability.
        default: break
        }
        guard let db = archive else { return false }
        switch op {
        case .load, .newer:
            let newer = op == .newer
            let cursor = input[newer ? "after" : "before"] as? [Any]
            let values = try db.page(chat, cursor: cursor, newer: newer, limit: 81)
            let page = newer ? Array(values.prefix(80)) : Array(values.suffix(80))
            events.append(CoreEvent(type: newer ? "newer" : "messages", chat: chat, messages: page,
                                    older: cursor != nil, complete: values.count <= 80, requested: true))
        case .around:
            guard let anchor = try db.get(chat, id)?.value else {
                events.append(CoreEvent(type: "load_failed", detail: "This message is no longer available.", chat: chat))
                return true
            }
            let cursor: [Any] = [Int64(anchor.timestamp), id]
            let before = try db.page(chat, cursor: cursor, limit: 41)
            let after = try db.page(chat, cursor: cursor, newer: true, limit: 41)
            events.append(CoreEvent(type: "around", chat: chat, messages: Array(before.suffix(40)) + [anchor] + Array(after.prefix(40)),
                                    complete: before.count <= 40, requested: true, more: after.count > 40))
        case .search:
            let query = input.text("query")
            let hits = try db.items("search", [query]).map(\.value)
            events.append(CoreEvent(type: "search", messages: hits, query: query))
        case .unlink:
            return request("unlink", db.account, db.account, "unlink") != nil
        case .older:
            guard let m = try db.items("oldest", [chat]).first?.value,
                  request("older", chat, try fields([db.account, m.fromMe ? "1" : "0", String(Int64(m.timestamp))]), m.id) != nil else {
                events.append(CoreEvent(type: "older", chat: chat, more: false))
                return false
            }
        case .read:
            var current = db.chat(chat)
            guard current.unread > 0 else { return true }
            if online && input.flag("receipts") {
                for row in try db.page(chat, limit: min(current.unread, 80)) where !row.fromMe {
                    _ = request("read", chat, row.sender, row.id)
                }
            }
            current.unread = 0
            db.update(current)
        case .played:
            guard input.flag("receipts"), let row = try db.get(chat, messageID)?.value, !row.fromMe else { return false }
            return request("played", chat, row.sender, row.id) != nil
        case .compose:
            return request(input.flag("composing") ? "typing" : "paused", chat) != nil
        case .setting:
            return request(type, chat, db.account, input.flag("value") ? "1" : "0") != nil
        case .mute:
            let until = input.number("until")
            let token = until > 0 ? "until:" + String(until) : input["until"] is NSNull ? "0" : "1"
            return request("mute", chat, db.account, token) != nil
        case .newContact, .saveContact, .ensure:
            var current = db.chat(chat)
            if !input.text("name").isEmpty && (op != .ensure || db.chats[chat] == nil) { current.name = input.text("name") }
            db.update(current)
            if op != .ensure {
                events.append(CoreEvent(type: "contacts", contacts: [.init(id: chat, name: current.name)]))
                if input.flag("to_phone") {
                    events.append(CoreEvent(type: "info", detail: "Saved in this app only. Phone contact sync is unavailable."))
                }
            }
            if op == .newContact { events.append(CoreEvent(type: "contact_ready", id: chat, name: current.name)) }
        case .send, .reply, .forward, .retry:
            var body = text
            var destination = chat
            var original: Message?
            if op == .reply {
                original = try db.get(chat, quoted)?.value
                guard let original, !["revoked", "ephemeral", "once"].contains(original.kind) else { return false }
            } else if op == .forward || op == .retry {
                guard let previous = try db.get(chat, op == .retry ? id : messageID)?.value,
                      op != .retry || (previous.status == "failed" && previous.fromMe) else { return false }
                body = previous.text
                if op == .forward {
                    destination = db.canonical(input.text("to"))
                    guard db.chats[destination] != nil, PhoneCore.address(destination) != 0 else { return false }
                    if previous.hasMedia {
                        guard let path = previous.mediaPath, let mime = previous.content?.media?.mime,
                              let url = CachedMedia.readableFile(URL(fileURLWithPath: path), root: db.root) else { return false }
                        let marker = previous.kind == "sticker" ? "; sticker=1" : previous.content?.gif == true ? "; gif=1" : ""
                        return sendLocal(url, chat: destination, mime: mime + marker)
                    }
                }
                guard previous.kind == "text" else { return false }
            }
            let payload = try original.map { try reference($0, db: db, body: body, reply: true) } ?? body
            guard let key = request(original == nil ? "send" : "reply", destination, payload, quoted) else { return false }
            outgoing[key] = Pending(chat: destination, request: "", text: body, quote: original.map(quote))
        case .react, .edit, .delete:
            let operation = op == .react ? "reaction" : type
            guard let row = try db.get(chat, op == .react ? messageID : id)?.value,
                  PhoneCore.mutation(operation, row, sameAuthor: row.fromMe, local: true) != 0 else { return false }
            let body = op == .react ? input.text("emoji") : text
            return request(operation, chat, try reference(row, db: db, body: body), row.id) != nil
        case .forget:
            try db.execute("BEGIN IMMEDIATE")
            do {
                try db.rows("forget", [chat, id])
                try db.rows("erase", [chat, id])
                try db.preview(chat)
                try flush()
                try db.execute("COMMIT")
            } catch { try? db.execute("ROLLBACK"); throw error }
            events.append(CoreEvent(type: "deleted", id: id, chat: chat))
        case .download:
            guard let row = try db.get(chat, messageID), let descriptor = row.media else {
                events.append(CoreEvent(type: "media", detail: "This file is unavailable.", id: messageID, chat: chat))
                return false
            }
            let mime = row.value.content?.media?.mime ?? ""
            let ext = mime.contains("ogg") ? "ogg" : UTType(mimeType: mime)?.preferredFilenameExtension ?? "bin"
            let dir = db.root.appendingPathComponent("media", isDirectory: true)
            try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
            let url = dir.appendingPathComponent(UUID().uuidString).appendingPathExtension(ext)
            guard let key = Self.take(downloadPhone(chat, descriptor, url.path)) else {
                events.append(CoreEvent(type: "media", detail: "Download failed.", id: messageID, chat: chat))
                return false
            }
            downloads[key] = (chat, messageID, url)
        case .attachment, .voice:
            let file = URL(fileURLWithPath: input.text("path"))
            let voice = op == .voice
            let limit = voice ? AttachmentImport.maximumVoiceBytes : 64 * 1024 * 1024
            guard !input.text("request").isEmpty,
                  let url = AttachmentImport.restoredURL(file, root: root, maximumSize: limit) else { return false }
            let caption = input.text("caption")
            let original = quoted.isEmpty ? nil : try db.get(chat, quoted)?.value
            guard quoted.isEmpty || original != nil else { return false }
            let reply = try original.map { try reference($0, db: db, reply: true) } ?? ""
            let mime = UTType(filenameExtension: url.pathExtension)?.preferredMIMEType ?? "application/octet-stream"
            let token = voice ? sendVoicePhone(chat, url.path, quoted, reply)
                : sendFilePhone(chat, mime, url.path, caption, quoted, reply)
            guard let key = Self.take(token) else { return false }
            outgoing[key] = Pending(chat: chat, request: input.text("request"), text: caption, quote: original.map(quote))
        case .avatar:
            guard portraits.count < 128 else { return false }
            portraits[chat] = (input.flag("full"), Date().addingTimeInterval(15))
        case .gif:
            let file = URL(fileURLWithPath: input.text("path"))
            guard let url = CachedMedia.readableFile(file, root: db.root.appendingPathComponent("cache/gifs")),
                  url.pathExtension == "mp4" else { return false }
            return sendLocal(url, chat: chat, mime: "video/mp4; gif=1", temporary: true)
        case .stickers, .saveSticker, .forgetSticker, .sticker:
            let folder = db.root.appendingPathComponent("stickers", isDirectory: true)
            let files = FileManager.default
            try files.createDirectory(at: folder, withIntermediateDirectories: true)
            let recent = try db.items("stickers", []).compactMap { $0.value.mediaPath }
            if op != .stickers {
                let path = input.text("path")
                let file = URL(fileURLWithPath: path)
                let saved = CachedMedia.readableFile(file, root: folder)
                let downloaded = CachedMedia.readableFile(file, root: db.root.appendingPathComponent("media"))
                guard let selected = saved ?? downloaded, selected.pathExtension == "webp" else { return false }
                switch op {
                case .forgetSticker:
                    guard let saved else { return false }
                    try files.removeItem(at: saved)
                case .saveSticker:
                    let target = folder.appendingPathComponent(selected.lastPathComponent)
                    if !files.fileExists(atPath: target.path) { try files.copyItem(at: selected, to: target) }
                default: return sendLocal(selected, chat: chat, mime: "image/webp; sticker=1")
                }
            }
            let paths = try files.contentsOfDirectory(at: folder, includingPropertiesForKeys: nil)
                .compactMap { CachedMedia.readableFile($0, root: folder)?.path }.sorted()
            events.append(CoreEvent(type: "stickers", saved: paths, recent: recent, packs: []))
        default: return false
        }
        return true
    }

    private func sendLocal(_ url: URL, chat: String, mime: String, temporary: Bool = false) -> Bool {
        guard let key = Self.take(sendFilePhone(chat, mime, url.path, "", "", "")) else { return false }
        outgoing[key] = Pending(chat: chat, request: "", text: "", quote: nil, temporary: temporary ? url : nil)
        return true
    }
}
