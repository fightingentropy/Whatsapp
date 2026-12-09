import AVKit
import SwiftUI

// TikTok and Facebook links played in place, cold-launch readiness, and work
// done ahead of opening: the latest pages of the top chats and, while in the
// background, the attachments that arrive with the backlog.

extension ChatStore {
    /// Top chats whose latest page is read into the conversation cache.
    static let prefetchCount = 3
    /// The splash never outlasts this, even if the archive is slow.
    static let launchPatience: Duration = .milliseconds(2500)
    /// Detail fetches in flight at once; a play tap may add one.
    static let clipSlots = 2

    /// A stopped worker never answers its page, download or link fetches.
    func forgetEngineWork() {
        prefetching.removeAll(); prefetchWork?.cancel(); prefetchWork = nil
        backgroundDownloads.removeAll()
        clipQueue.removeAll(); pendingClipPlay = nil
        for (link, load) in clips {
            if case .fetching(_, let known) = load { clips[link] = known.map(ClipLoad.ready) }
        }
    }

    // MARK: Launch

    func scheduleLaunchTimeout() {
        guard !launchReady else { return }
        Task { @MainActor [weak self] in
            try? await Task.sleep(for: Self.launchPatience)
            if self?.launchReady == false { self?.launchReady = true }
        }
    }

    func checkLaunchReady() {
        guard !launchReady else { return }
        if !hasSession || (chatsLoaded && launchPrefetched && prefetching.isEmpty) { launchReady = true }
    }

    // MARK: Conversation prefetch

    /// Reads the top chats' latest pages ahead of opening: at once for the
    /// launch, otherwise shortly after a burst of changes settles.
    func schedulePrefetch() {
        guard !isDemo, engineStarted else { return }
        guard !prefetchTargets.isEmpty else { launchPrefetched = true; return }
        if !launchPrefetched { prefetchRecentChats(); return }
        guard prefetchWork == nil else { return }
        let work = DispatchWorkItem { [weak self] in
            self?.prefetchWork = nil
            self?.prefetchRecentChats()
        }
        prefetchWork = work
        DispatchQueue.main.asyncAfter(deadline: .now() + 1.5, execute: work)
    }

    private var prefetchTargets: [String] {
        var targets: [String] = []
        for chat in chats where !chat.archived {
            guard targets.count < Self.prefetchCount else { break }
            targets.append(chat.id)
        }
        return targets.filter { $0 != selectedChat && !recentConversations.contains($0) && !prefetching.contains($0) }
    }

    func prefetchRecentChats() {
        guard !isDemo, engineStarted else { return }
        launchPrefetched = true
        for chat in prefetchTargets {
            prefetching.insert(chat)
            let ticket = UUID()
            pageReplies.append((ticket, false, chat))
            engine.send(["type": "load", "chat": chat]) { [weak self] accepted in
                guard !accepted, let self else { return }
                pageReplies.removeAll { $0.id == ticket }
                prefetching.remove(chat)
                checkLaunchReady()
            }
        }
    }

    /// Files a prefetched page for opening, unless the chat opened meanwhile
    /// (it asked for its own page) or the reply is not a page of it.
    func finishPrefetch(_ chat: String, _ event: CoreEvent) {
        prefetching.remove(chat)
        let chat = canonical(chat)
        guard event.type == "messages", event.chat.map(canonical) == chat, chat != selectedChat else { return }
        let messages = ConversationMessages.merge([], (event.messages ?? []).map { message in
            var message = message; message.chat = chat; return message
        })
        let history = phoneHistory[chat]
        recentConversations.insert(.init(messages: messages, archiveComplete: event.complete ?? false,
            phoneComplete: history?.complete ?? false, newerComplete: true,
            phoneRetryAfter: history?.retryAfter ?? .distantPast, anchor: nil), for: chat)
    }

    // MARK: Background downloads

    /// Nothing the background refresh started is still downloading.
    var backgroundWorkDone: Bool {
        backgroundDownloads.isEmpty && !clips.values.contains { if case .fetching = $0 { true } else { false } }
    }

    /// While the app is away, a new message's picture, voice message, sticker,
    /// small video or linked TikTok/Facebook video downloads right away, so it
    /// is there when the chat opens. Bounded in count and size.
    func prefetchInBackground(_ message: Message) {
        guard !isDemo, !foreground, engineStarted, preferences.autoDownload else { return }
        if let link = clipLink(message) {
            if clips[link]?.info?.complete != true, !clipFetching(link) { requestClip(link, video: true) }
            return
        }
        let limit: UInt64 = message.kind == "video" ? 16 * 1024 * 1024 : 8 * 1024 * 1024
        guard message.hasMedia, message.mediaPath == nil, message.content?.gif != true,
              ["image", "audio", "sticker", "video"].contains(message.kind),
              let size = message.content?.media?.size, size <= limit,
              backgroundDownloads.count < 24, backgroundDownloads.insert(message.id).inserted else { return }
        engine.send(["type": "download", "chat": message.chat, "message": message.id]) { [weak self] accepted in
            if !accepted { self?.backgroundDownloads.remove(message.id) }
        }
    }

    // MARK: Linked videos

    /// The TikTok or Facebook link a message plays in place, while its site is on.
    func clipLink(_ message: Message) -> String? {
        guard let link = message.clip else { return nil }
        switch message.clipSite {
        case "tiktok": return preferences.playsTikTok ? link : nil
        case "facebook": return preferences.playsFacebook ? link : nil
        default: return nil
        }
    }

    private func clipFetching(_ link: String) -> Bool {
        if case .fetching = clips[link] { true } else { false }
    }

    private var clipsInFlight: Int {
        clips.values.reduce(0) { count, load in if case .fetching = load { count + 1 } else { count } }
    }

    /// Asks for a link's cover and details once its bubble comes into view
    /// (with automatic downloads, its video too), a few at a time.
    func loadClip(_ link: String) {
        guard !isDemo, clips[link] == nil else { return }
        guard clipsInFlight < Self.clipSlots else {
            if !clipQueue.contains(link) { clipQueue.append(link) }
            return
        }
        requestClip(link, video: preferences.autoDownload)
    }

    func requestClip(_ link: String, video: Bool) {
        let known = clips[link]?.info
        clips[link] = .fetching(video: video, known: known)
        engine.send(["type": "clip", "link": link, "video": video]) { [weak self] accepted in
            guard !accepted, let self, self.clipFetching(link) else { return }
            // Not running: show what was known; the next view or tap asks again.
            self.clips[link] = known.map(ClipLoad.ready)
            if self.pendingClipPlay?.link == link { self.pendingClipPlay = nil }
        }
    }

    func finishClip(_ event: CoreEvent) {
        guard let link = event.link else { return }
        // A details-only answer must not end a media download in flight.
        if event.video != true, case .fetching(true, _) = clips[link], event.clip?.complete != true { return }
        clips[link] = event.clip.map(ClipLoad.ready) ?? .failed(event.detail ?? "Could not load this video")
        if let pending = pendingClipPlay, pending.link == link {
            pendingClipPlay = nil
            if case .ready(let info) = clips[link], info.video != nil, selectedChat == pending.chat,
               let message = messages.first(where: { $0.id == pending.message }) {
                playClip(message, link: link)
            }
        }
        while clipsInFlight < Self.clipSlots, !clipQueue.isEmpty {
            let next = clipQueue.removeFirst()
            if clips[next] == nil { requestClip(next, video: preferences.autoDownload) }
        }
    }

    /// Plays a downloaded clip in the conversation's one native player, or
    /// downloads it (or a photo post's pictures) and plays once it arrives.
    func playClip(_ message: Message, link: String) {
        guard !isDemo else { return }
        if let info = clips[link]?.info, info.isPhotos {
            if !info.complete, !clipFetching(link) { requestClip(link, video: true) }
            return
        }
        if case .ready(let info) = clips[link], let url = localURL(info.video),
           FileManager.default.fileExists(atPath: url.path) {
            guard !audio.hasRecording else { error = "Finish or discard the voice recording first."; return }
            audioRequest = UUID(); audio.stopPlayback()
            let chat = canonical(message.chat)
            Task {
                guard selectedChat == chat, foreground else { return }
                await video.play(url, id: message.id)
            }
            return
        }
        pendingClipPlay = (canonical(message.chat), message.id, link)
        if case .fetching(true, _) = clips[link] { return }
        requestClip(link, video: true)
    }
}

/// A TikTok or Facebook link as a player of fixed size: portrait for TikToks
/// and Facebook reels, landscape for other Facebook videos, known from the
/// link alone so the row never changes height. The cover shows first; the
/// video downloads on tap (or automatically) and plays in the shared player.
/// A TikTok photo post pages through its pictures. The site's logo in the
/// corner opens the post.
struct ClipPlayer: View {
    let message: Message
    let link: String
    @Environment(ChatStore.self) private var store
    @Environment(\.openURL) private var openURL
    @State private var page = 0

    private var site: String { message.clipSite == "facebook" ? "Facebook" : "TikTok" }
    private var size: CGSize {
        message.clipPortrait == false ? CGSize(width: 260, height: 146) : CGSize(width: 220, height: 391)
    }

    var body: some View {
        let load = store.clips[link]
        let info = load?.info
        let playing = store.video.id == message.id && store.video.player != nil
        ZStack {
            Color.black
            if store.video.id == message.id, let player = store.video.player {
                VideoPlayer(player: player).accessibilityLabel("\(site) video player")
            } else if let info, info.isPhotos, !info.photos.isEmpty {
                photos(info)
            } else {
                Button { store.playClip(message, link: link) } label: { poster(load, info) }
                    .buttonStyle(.plain)
                    .accessibilityLabel(info?.isPhotos == true ? "Load \(site) photos" : "Play \(site) video")
            }
        }
        .frame(width: size.width, height: size.height)
        .overlay(alignment: .topLeading) { if !playing { badge } }
        .clipShape(RoundedRectangle(cornerRadius: 10))
        .task(id: link) { store.loadClip(link) }
        .onScrollVisibilityChange(threshold: 0.1) { visible in if !visible { store.video.pause(message.id) } }
        .onDisappear { store.video.pause(message.id) }
        .accessibilityIdentifier("clip-\(message.id)")
    }

    /// The site's round logo, which is the link to the post, so a linked video
    /// never passes for an attachment from the sender.
    private var badge: some View {
        let facebook = site == "Facebook"
        return Button { if let url = URL(string: link) { openURL(url) } } label: {
            Image(facebook ? "FacebookMark" : "TikTokMark")
                .resizable().scaledToFit()
                .frame(width: facebook ? 18 : 15, height: facebook ? 18 : 15)
                .foregroundStyle(.white)
                .frame(width: 28, height: 28)
                .background(facebook ? Color(red: 0x18 / 255, green: 0x77 / 255, blue: 0xF2 / 255) : .black, in: Circle())
                .overlay(Circle().strokeBorder(.white.opacity(0.25), lineWidth: 1))
                .contentShape(Circle().inset(by: -8))
        }
        .buttonStyle(.plain).padding(10)
        .accessibilityLabel("Open in \(site)")
    }

    private func poster(_ load: ClipLoad?, _ info: CoreEvent.ClipInfo?) -> some View {
        let fetchingMedia: Bool = if case .fetching(true, _) = load { true } else { false }
        let failed: String? = if case .failed(let reason) = load { reason }
            else if store.video.failedID == message.id { "Cannot play this \(site == "TikTok" ? "TikTok" : "Facebook video")" }
            else { nil }
        return ZStack {
            if let url = store.localURL(info?.cover) {
                LocalImage(url: url, maximumSize: 720).scaledToFit()
            }
            caption(info)
            VStack(spacing: 10) {
                Group {
                    if fetchingMedia { ProgressView().tint(.white) }
                    else {
                        Image(systemName: failed != nil ? "arrow.clockwise" : (info?.isPhotos == true ? "arrow.down" : "play.fill"))
                            .font(.title2).foregroundStyle(.white)
                    }
                }
                .frame(width: 56, height: 56)
                .background(.black.opacity(0.45), in: Circle())
                .overlay(Circle().strokeBorder(.white.opacity(0.18), lineWidth: 1))
                if let failed {
                    Text("\(failed) · tap to retry").font(.caption2).foregroundStyle(.white)
                        .multilineTextAlignment(.center).padding(.horizontal, 12)
                }
            }
            // The length sits opposite the logo, as on the desktop.
            if let seconds = info?.seconds, seconds > 0, failed == nil {
                VStack { HStack {
                    Spacer()
                    Text(Duration.seconds(seconds).formatted(.time(pattern: .minuteSecond)))
                        .font(.caption2.weight(.semibold).monospacedDigit()).foregroundStyle(.white)
                        .padding(.horizontal, 8).padding(.vertical, 4).background(.black.opacity(0.45), in: Capsule())
                }.padding(.horizontal, 10).padding(.vertical, 14); Spacer() }
            }
        }
    }

    @ViewBuilder private func caption(_ info: CoreEvent.ClipInfo?) -> some View {
        if let info, !info.author.isEmpty || !info.caption.isEmpty {
            VStack(alignment: .leading, spacing: 3) {
                Spacer()
                if !info.author.isEmpty {
                    // TikTok names a handle; Facebook a page or person.
                    Text(site == "TikTok" ? "@\(info.author)" : info.author).font(.caption.weight(.semibold)).lineLimit(1)
                }
                if !info.caption.isEmpty { Text(info.caption).font(.caption2).lineLimit(2) }
            }
            .foregroundStyle(.white)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.horizontal, 12).padding(.bottom, 12).padding(.top, 30)
            .background(alignment: .bottom) {
                // Eased, so the picture stays clear until near the text.
                LinearGradient(stops: [.init(color: .clear, location: 0), .init(color: .black.opacity(0.18), location: 0.45),
                                       .init(color: .black.opacity(0.7), location: 1)],
                               startPoint: .top, endPoint: .bottom).frame(height: 110)
            }
        }
    }

    private func photos(_ info: CoreEvent.ClipInfo) -> some View {
        TabView(selection: $page) {
            ForEach(Array(info.photos.enumerated()), id: \.offset) { index, path in
                Group {
                    if let url = store.localURL(path) { LocalImage(url: url, maximumSize: 1200).scaledToFit() }
                    else { Color.black }
                }.tag(index)
            }
        }
        .tabViewStyle(.page(indexDisplayMode: info.photos.count > 1 ? .always : .never))
        .accessibilityLabel("\(site) photos, \(info.photos.count) pictures")
    }
}

/// The launch screen's mark, pulsing, until the chats are ready.
struct LaunchSplash: View {
    @State private var pulse = false

    var body: some View {
        ZStack {
            Color("LaunchBackground").ignoresSafeArea()
            Image("LaunchMark")
                .scaleEffect(pulse ? 1.07 : 1)
                .opacity(pulse ? 0.8 : 1)
        }
        .onAppear {
            withAnimation(.easeInOut(duration: 0.85).repeatForever(autoreverses: true)) { pulse = true }
        }
        .accessibilityElement()
        .accessibilityLabel("Opening your chats")
    }
}
