import Foundation

struct Chat: Codable, Identifiable, Equatable {
    let id: String
    var name: String
    let kind: String
    var timestamp: TimeInterval
    var unread: Int
    var archived: Bool
    var pinned: Bool
    let readOnly: Bool
    var preview: String
    var mutedUntil: TimeInterval? = nil
    var participants: [String]? = nil

    var muted: Bool { mutedUntil.map { $0 == 0 || $0 > Date().timeIntervalSince1970 } ?? false }
}

struct Message: Codable, Identifiable, Equatable {
    let id: String
    var chat: String
    let sender: String
    let senderName: String?
    let fromMe: Bool
    let timestamp: TimeInterval
    var kind: String
    var text: String
    var status: String
    var edited: Bool
    var mediaPath: String?
    let hasMedia: Bool
    var mediaState: String
    var mediaError: String?
    let quote: Quote?
    var reactions: [String]
    var deliveredAt: TimeInterval? = nil
    var readAt: TimeInterval? = nil
    var forwarded: Bool? = nil
    var mentions: [Mention]? = nil
    var content: RichContent? = nil
    var reactionDetails: [Reaction]? = nil
    /// A TikTok or Facebook link the bubble can play in place (canonical, from
    /// the shared Rust finder), its site, the text without it, and its shape.
    var clip: String? = nil
    var clipSite: String? = nil
    var clipText: String? = nil
    var clipPortrait: Bool? = nil

    var canEdit: Bool { fromMe && kind == "text" && Date().timeIntervalSince1970 - timestamp <= 900 }
    var canRevoke: Bool { fromMe && kind != "revoked" && Date().timeIntervalSince1970 - timestamp <= 172_800 }

    struct Mention: Codable, Equatable { let user: String; let id: String }
    struct Reaction: Codable, Equatable {
        let sender: String
        let from_me: Bool
        let emoji: String
    }

    struct RichContent: Codable, Equatable {
        var kind: String
        var preview: LinkPreview? = nil
        var seconds: Double? = nil
        var gif: Bool? = nil
        var voice_note: Bool? = nil
        var waveform: [UInt8]? = nil
        var animated: Bool? = nil
        var media: Media? = nil
        var file_name: String? = nil
        var latitude: Double? = nil
        var longitude: Double? = nil
        var name: String? = nil
        var address: String? = nil
        var display_name: String? = nil
        var vcard: String? = nil
        var question: String? = nil
        var options: [String]? = nil
    }
    struct LinkPreview: Codable, Equatable { let url: String; let title: String?; let description: String? }
    struct Media: Codable, Equatable { let mime: String; let size: UInt64; let width: Int?; let height: Int? }

    struct Quote: Codable, Equatable {
        let id: String
        let sender: String
        let text: String
        var senderName: String? = nil
        var mentions: [Mention]? = nil
    }
}

struct CoreBatch: Decodable {
    let version: Int
    let events: [CoreEvent]
}

struct CoreEvent: Decodable {
    let type: String
    var status: String? = nil
    var qr: String? = nil
    var code: String? = nil
    var detail: String? = nil
    var id: String? = nil
    var name: String? = nil
    var chat: String? = nil
    var chats: [Chat]? = nil
    var messages: [Message]? = nil
    var message: Message? = nil
    var older: Bool? = nil
    var complete: Bool? = nil
    var requested: Bool? = nil
    var from: String? = nil
    var into: String? = nil
    var path: String? = nil
    var revision: String? = nil
    var active: Bool? = nil
    var progress: Int? = nil
    var more: Bool? = nil
    var disabled: Bool? = nil
    var contacts: [Contact]? = nil
    var query: String? = nil
    var composing: Bool? = nil
    var online: Bool? = nil
    var lastSeen: TimeInterval? = nil
    var full: Bool? = nil
    var about: String? = nil
    var gifs: [GifItem]? = nil
    var saved: [String]? = nil
    var recent: [String]? = nil
    var packs: [StickerPack]? = nil
    var messageID: String? = nil
    var link: String? = nil
    var video: Bool? = nil
    var clip: ClipInfo? = nil

    /// What a TikTok or Facebook link shows; paths are under the app's cache.
    struct ClipInfo: Decodable, Equatable {
        var author = ""
        var caption = ""
        var width = 0
        var height = 0
        var seconds = 0
        var photoSizes: [[Int]] = []
        var cover: String? = nil
        var video: String? = nil
        var photos: [String] = []
        var isPhotos: Bool { !photoSizes.isEmpty }
        var complete: Bool { isPhotos ? photos.count == photoSizes.count : video != nil }
    }

    struct Contact: Decodable, Equatable {
        let id: String
        let name: String?
        var fullName: String? = nil
        var pushName: String? = nil
    }
}

struct GifItem: Codable, Identifiable, Equatable {
    let id: String
    let still: String?
    let mp4: String
    let width: Int
    let height: Int
}

struct StickerPack: Codable, Identifiable, Equatable {
    var id: String { dir }
    let name: String
    let dir: String
    let stickers: [String]
}

struct PendingAttachment: Identifiable, Codable, Equatable {
    let id: UUID
    let url: URL
    var name: String { url.lastPathComponent }
    init(url: URL, id: UUID = UUID()) { self.url = url; self.id = id }
}

struct OutgoingAttachment: Identifiable, Codable, Equatable {
    enum State: String, Codable { case queued, uploading, failed }
    let id: String
    var chat: String
    let file: PendingAttachment
    let caption: String
    let mentions: [String]
    var state: State = .queued
    var error: String?
    // Optional fields keep existing version-1 draft snapshots readable.
    var voice: Bool? = nil
    var quoting: String? = nil
}

struct Preferences: Codable, Equatable {
    var theme = "dark"
    var sendTyping = true
    var autoDownload = true
    var senderPictures = false
    var contactNames = true
    var saveContactsToPhone = false
    var notifications = false
    var giphyKey = ""
    var textSize = 17.0
    var recentEmoji: [String] = []
    // Optional so snapshots saved before these switches still decode.
    var tiktokInline: Bool? = nil
    var facebookInline: Bool? = nil

    var playsTikTok: Bool {
        get { tiktokInline ?? true }
        set { tiktokInline = newValue }
    }
    var playsFacebook: Bool {
        get { facebookInline ?? true }
        set { facebookInline = newValue }
    }
}

/// Where the phone stands with one TikTok or Facebook link.
enum ClipLoad: Equatable {
    /// `video` when the media is being downloaded too; `known` keeps what an
    /// earlier fetch showed meanwhile.
    case fetching(video: Bool, known: CoreEvent.ClipInfo?)
    case ready(CoreEvent.ClipInfo)
    case failed(String)

    var info: CoreEvent.ClipInfo? {
        switch self {
        case .ready(let info): info
        case .fetching(_, let known): known
        case .failed: nil
        }
    }
}

enum ConversationMessages {
    // History replays and live updates share IDs. Do not append duplicates or let a
    // receipt for a message outside this page grow the loaded conversation.
    static func merge(_ existing: [Message], _ incoming: [Message]) -> [Message] {
        OrderedUpdates.merge(existing, incoming) {
            $0.timestamp == $1.timestamp ? $0.id < $1.id : $0.timestamp < $1.timestamp
        }
    }
}
