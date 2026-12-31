import Foundation
import UIKit

extension PhoneSession {
    func handle(_ r: PhoneFields, db: PhoneArchive) throws {
        let kind = r.text("kind")
        let jid = r.text("chat")
        let id = r.text("id")
        guard PhoneCore.address(jid) != 0 else { return }
        let chat = db.canonical(jid)
        var current = db.chat(chat)
        switch kind {
        case "identity":
            let into = r.text("phone")
            guard jid.hasSuffix("@lid"), into.hasSuffix("@s.whatsapp.net"), PhoneCore.address(into) == 1,
                  db.aliases[jid] == nil else { return }
            try db.rows("identity", [jid, into])
            db.aliases[jid] = into
            for name in ["redactions", "merge", "merge_removed", "merge_timer"] {
                try db.rows(name, [into, jid])
            }
            try db.rows("purge", [into, into])
            for name in ["drop_items", "drop_removed", "drop_timer"] { try db.rows(name, [jid]) }
            try db.rows("drop_thread", [jid])
            if let old = db.chats.removeValue(forKey: jid) {
                var target = db.chat(into)
                if target.name.hasPrefix("+") && old.name != jid { target.name = old.name }
                target.unread = max(target.unread, old.unread)
                db.update(target)
            }
            if db.chats[into] != nil { try db.preview(into) }
            events.append(CoreEvent(type: "merged", from: jid, into: into))
        case "chat", "group_name", "archive", "pin", "mute":
            if !r.text("name").isEmpty { current.name = r.text("name") }
            if let archived = r["archived"] as? Bool { current.archived = archived }
            if let pinned = r["pinned"] as? Bool { current.pinned = pinned }
            if let muted = r["muted"] as? Bool { current.mutedUntil = muted ? Double(r.number("muted_until")) : nil }
            if let unread = r["unread"] as? Int { current.unread = max(0, unread) }
            db.update(current)
        case "contact", "push":
            let name = r.text("name")
            guard !name.isEmpty else { return }
            if kind == "contact" || current.name == chat || current.name.hasPrefix("+") {
                current.name = name
                if db.chats[chat] != nil { db.update(current) }
            }
            events.append(CoreEvent(type: "contacts", contacts: [.init(id: chat, name: current.name)]))
        case "timer":
            try db.rows("timer", [chat, String(r.number("seconds")), String(r.number("epoch"))])
        case "typing":
            events.append(CoreEvent(type: "typing", id: chat, chat: chat, composing: r.flag("typing")))
        case "older":
            events.append(CoreEvent(type: "older", chat: chat, more: r.number("count") > 0))
        case "op_failed":
            if r.text("type") == "older" { events.append(CoreEvent(type: "older", chat: chat, more: true)) }
            events.append(CoreEvent(type: "error", detail: "WhatsApp could not complete the request. Check the chat and try again."))
        case "receipt", "phone_read":
            guard var row = try db.get(chat, id) else { return }
            if kind == "phone_read" {
                if !row.value.fromMe && row.value.timestamp >= current.timestamp {
                    current.unread = 0
                    db.update(current)
                }
                return
            }
            guard row.value.fromMe, current.kind != "group" else { return }
            row.value.status = PhoneCore.delivery(row.value.status, r.text("type"), receipt: true)
            try db.put(row)
            events.append(CoreEvent(type: "message", message: row.value))
        case "downloaded", "download_failed":
            guard let job = downloads.removeValue(forKey: id), db.canonical(job.chat) == chat else { return }
            if kind == "downloaded", let local = CachedMedia.readableFile(job.url, root: db.root),
               var row = try db.get(chat, job.id), row.media != nil {
                row.value.mediaPath = local.path
                try db.put(row)
                events.append(CoreEvent(type: "media", id: job.id, chat: chat, path: local.path))
            } else {
                events.append(CoreEvent(type: "media", detail: "Could not download this file.", id: job.id, chat: chat))
            }
        case "message", "sent", "failed":
            try receive(r, chat: chat, db: db)
        case "edit", "reaction", "delete":
            try mutate(r, chat: chat, db: db)
        default: break
        }
    }

    private func receive(_ r: PhoneFields, chat: String, db: PhoneArchive) throws {
        let id = r.text("id")
        guard !id.isEmpty, id.utf8.count <= 256 else { return }
        let ack = r.text("kind") != "message"
        let pending = ack ? outgoing.removeValue(forKey: id) : nil
        if let temp = pending?.temporary { try? FileManager.default.removeItem(at: temp) }
        if let pending, db.canonical(pending.chat) != chat { return }
        let failed = r.text("kind") == "failed"
        if let pending, !pending.request.isEmpty {
            events.append(CoreEvent(type: "attachment", id: pending.request, chat: chat, messageID: failed ? nil : id))
        }
        if failed {
            if let pending, pending.request.isEmpty {
                events.append(CoreEvent(type: "error", detail: "Message not sent. Check the chat before retrying."))
                // A missing timer is not permission to archive failed text.
                guard !r.flag("timed"), request("untimed", chat, db.account, id) != nil else { return }
            } else { return }
        }
        let history = r.flag("history")
        let own = ack || r.flag("own")
        let previous = try db.get(chat, id)
        let removed = try !db.rows("removed", [chat, id]).isEmpty
        let plan = PhoneCore.receive(r.text("type"), previous: previous?.value, removed: removed,
                                     history: history, own: own, timed: r.flag("timed"))
        guard plan != 0 else { return }
        let status: String
        switch r.number("status") {
        case 3: status = "delivered"
        case 4: status = "read"
        case 5: status = "played"
        case 6: status = "failed"
        default: status = failed ? "failed" : "sent"
        }
        if plan == 5, var old = previous {
            guard own, old.value.fromMe else { return }
            let next = PhoneCore.delivery(old.value.status, status)
            if next != old.value.status {
                old.value.status = next
                try db.put(old)
                events.append(CoreEvent(type: "message", message: old.value))
            }
            return
        }
        let restricted = plan == 3 || plan == 4
        let kind = plan == 3 ? "once" : plan == 4 ? "ephemeral" : r.text("type").isEmpty ? "text" : r.text("type")
        let labels = ["image": "Photo", "video": "Video", "audio": "Audio", "document": "File", "sticker": "Sticker",
                      "once": "View once on your phone", "ephemeral": "Disappearing message", "other": "Unsupported message"]
        let media = restricted ? nil : r["media"] as? String
        let body = restricted ? "" : r.text("body").isEmpty ? pending?.text ?? "" : r.text("body")
        let sender = own ? db.account : db.canonical(r.text("sender"))
        let when = r.number("epoch")
        let timestamp = (1...253402300799).contains(when) ? Double(when) : Date().timeIntervalSince1970.rounded(.down)
        var quote: Message.Quote?
        if !restricted {
            quote = pending?.quote
            if !r.text("quote_id").isEmpty {
                quote = Message.Quote(id: r.text("quote_id"), sender: r.text("quote_sender"), text: r.text("quote"))
            }
        }
        var message = Message(id: id, chat: chat, sender: sender, senderName: r["name"] as? String,
                              fromMe: own, timestamp: timestamp, kind: kind,
                              text: body.isEmpty ? labels[kind] ?? "" : body, status: status,
                              edited: false, mediaPath: nil, hasMedia: media != nil, mediaState: "idle",
                              mediaError: nil, quote: quote, reactions: [])
        if media != nil {
            let mime = r.text("mime")
            let seconds = r.number("seconds")
            let wave = Data(base64Encoded: r.text("waveform")).map { Array($0.prefix(256)) }
            message.content = .init(kind: kind, seconds: seconds > 0 ? Double(seconds) : nil,
                                    gif: r.flag("gif"), voice_note: r.flag("ptt"), waveform: wave,
                                    media: .init(mime: mime, size: UInt64(clamping: r.number("size")),
                                                 width: r["width"] as? Int, height: r["height"] as? Int),
                                    file_name: kind == "document" ? body : nil)
        } else if restricted || kind == "other" {
            message.content = .init(kind: plan == 3 ? "view_once" : "unsupported")
        }
        if !restricted, let ids = r["mentions"] as? [String] {
            message.mentions = ids.filter { PhoneCore.address($0) == 1 }.map {
                Message.Mention(user: String($0.prefix(while: { $0 != "@" })), id: db.canonical($0))
            }
        }
        try db.put(PhoneRow(value: message, media: media))
        var current = db.chat(chat)
        if current.timestamp <= timestamp {
            current.timestamp = timestamp
            current.preview = message.text
        }
        if plan == 2 { current.unread += 1 }
        if !own && !r.text("name").isEmpty && current.kind == "direct" && (current.name == chat || current.name.hasPrefix("+")) {
            current.name = r.text("name")
        }
        if !own && current.kind == "group" && PhoneCore.address(sender) == 1 && !(current.participants ?? []).contains(sender) {
            current.participants = (current.participants ?? []) + [sender]
        }
        db.update(current)
        events.append(CoreEvent(type: "messages", chat: chat, messages: [message], older: history))
        if plan == 2 { events.append(CoreEvent(type: "incoming", message: message)) }
    }

    private func mutate(_ r: PhoneFields, chat: String, db: PhoneArchive) throws {
        let id = r.text("id")
        let kind = r.text("kind")
        guard var row = try db.get(chat, id) else {
            if kind == "delete" { try db.rows("forget", [chat, id]) }
            return
        }
        let m = row.value
        let own = r.flag("own")
        let sender = own ? db.account : db.canonical(r.text("sender"))
        let same = own == m.fromMe && (own || sender == db.canonical(m.sender))
        switch PhoneCore.mutation(kind, m, sameAuthor: same, local: false) {
        case 1:
            let epoch = r.number("reaction_ms")
            guard !sender.isEmpty, epoch >= (row.reactions[sender] ?? 0) else { return }
            row.reactions[sender] = epoch
            var details = (m.reactionDetails ?? []).filter { db.canonical($0.sender) != sender }
            if !r.text("body").isEmpty { details.append(.init(sender: sender, from_me: own, emoji: r.text("body"))) }
            row.value.reactionDetails = details
            row.value.reactions = details.map(\.emoji)
        case 2:
            row.value.text = r.text("body")
            row.value.edited = true
        case 3:
            row = PhoneRow(value: Message(id: id, chat: chat, sender: m.sender, senderName: m.senderName,
                fromMe: m.fromMe, timestamp: m.timestamp, kind: "revoked", text: "Message deleted", status: m.status,
                edited: false, mediaPath: nil, hasMedia: false, mediaState: "idle", mediaError: nil, quote: nil, reactions: []))
        default: return
        }
        try db.put(row)
        if kind != "reaction" { try db.preview(chat) }
        events.append(CoreEvent(type: "message", message: row.value))
    }

    func pollPortraits() throws {
        guard !portraits.isEmpty, let db = archive else { return }
        let dir = db.root.appendingPathComponent("cache/avatars", isDirectory: true)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let size = 86
        let length = size * size * 4
        var bytes = [UInt8](repeating: 0, count: length)
        for (jid, pending) in Array(portraits.prefix(8)) {
            guard pending.expires > Date() else { portraits[jid] = nil; continue }
            guard portraitPhone(jid, &bytes, length) > 0,
                  let source = CGDataProvider(data: Data(bytes) as CFData),
                  let image = CGImage(width: size, height: size, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: size * 4,
                                      space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.premultipliedLast.rawValue),
                                      provider: source, decode: nil, shouldInterpolate: true, intent: .defaultIntent),
                  let data = UIImage(cgImage: image).jpegData(compressionQuality: 0.92) else { continue }
            portraits[jid] = nil
            let file = CachedMedia.avatarFile(root: db.root, id: jid, full: pending.full)
            try data.write(to: file, options: .atomic)
            events.append(CoreEvent(type: "avatar", id: jid, path: file.path, full: pending.full))
        }
    }
}
