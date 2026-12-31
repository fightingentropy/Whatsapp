import SwiftUI
import Observation

@MainActor
@Observable
final class ChatStore {
    var chats: [Chat] = [] { didSet { indexChats() } }
    var messages: [Message] = []
    var selectedChat: String?
    var status = "starting"
    var hasSession: Bool
    var qr: String?
    var pairingCode: String?
    var pairingBusy = false
    var pairingInterrupted = false
    var loading = false
    var fetchingPhone = false
    var archiveComplete = false
    var phoneComplete = false
    var syncProgress: Int?
    /// The archived chat list has arrived at least once; until then an empty
    /// list means "not read yet", not "no chats".
    var chatsLoaded = false
    var error: String?
    @ObservationIgnored var avatars: [String: String] = [:] { didSet { syncIdentityValues(oldValue, avatars) { $0.avatar = $1 } } }
    @ObservationIgnored var avatarRevisions: [String: String] = [:] { didSet { syncIdentityValues(oldValue, avatarRevisions) { $0.revision = $1 } } }
    @ObservationIgnored var contactNames: [String: String] = [:] { didSet { syncIdentityValues(oldValue, contactNames) { $0.savedName = $1 } } }
    var aliases: [String: String] = [:] { didSet { indexContacts() } }
    var drafts: [String: String] = [:] { didSet { scheduleDraftSave() } }
    var draftReplies: [String: Message] = [:] { didSet { scheduleDraftSave() } }
    var outgoingAttachments: [OutgoingAttachment] = [] { didSet { scheduleDraftSave() } }
    @ObservationIgnored var uploadingAttachment: String?
    @ObservationIgnored var draftSaveWork: DispatchWorkItem?
    @ObservationIgnored var draftStorage: DraftStorage?
    @ObservationIgnored var draftRecoveryBlocked = false
    var reply: Message?
    var accountName = "Your account"
    var accountID: String?
    var accountAbout: String?
    var navigation: [String] = []
    var selectedTab = "chats"
    var preferences: Preferences { didSet {
        if !isDemo, let data = try? JSONEncoder().encode(preferences) { defaults.set(data, forKey: "preferences") }
    } }
    var searchQuery = ""
    var searchHits: [Message] = []
    var searching = false
    var editing: Message?
    var attachments: [String: [PendingAttachment]] = [:] { didSet { scheduleDraftSave() } }
    @ObservationIgnored var typing: [String: [String: Date]] = [:] { didSet { syncIdentityValues(oldValue, typing) { $0.typing = $1 ?? [:] } } }
    @ObservationIgnored var presence: [String: (online: Bool, lastSeen: TimeInterval?)] = [:] { didSet {
        for id in Set(oldValue.keys).union(presence.keys) {
            let value = identity(canonical(id))
            if value.online != (presence[id]?.online ?? false) { value.online = presence[id]?.online ?? false }
            if value.lastSeen != presence[id]?.lastSeen { value.lastSeen = presence[id]?.lastSeen }
        }
    } }
    @ObservationIgnored var fullAvatars: [String: String] = [:] { didSet { syncIdentityValues(oldValue, fullAvatars) { $0.fullAvatar = $1 } } }
    var contacts: [CoreEvent.Contact] = [] { didSet { indexContacts() } }
    @ObservationIgnored var identities: [String: IdentityPresentation] = [:]
    @ObservationIgnored var contactIDs: Set<String> = []
    @ObservationIgnored var chatsByID: [String: Chat] = [:]
    var scrollTarget: String?
    var newerComplete = true
    var loadingNewer = false
    var restoredAnchor: String?
    @ObservationIgnored var visibleMessageIDs: [String] = []
    @ObservationIgnored var visibleMessageFrames: [String: CGRect] = [:]
    @ObservationIgnored var messageViewport = CGRect.zero
    @ObservationIgnored var selectionActive = false
    @ObservationIgnored var loadLatestAfterPage = false
    /// One ticket per accepted load/around/newer command, in send order. The
    /// worker answers each with exactly one page reply, in FIFO order; tickets
    /// abandoned by a visit boundary or merge discard their late reply.
    /// A `prefetch` ticket warms the conversation cache for that chat instead
    /// of answering the open window.
    @ObservationIgnored var pageReplies: [(id: UUID, live: Bool, prefetch: String?)] = []
    /// Chats whose latest page is being read into the cache ahead of opening.
    @ObservationIgnored var prefetching: Set<String> = []
    @ObservationIgnored var prefetchRetryAfter: [String: Date] = [:]
    @ObservationIgnored var prefetchWork: DispatchWorkItem?
    /// The chat list and its first pages are ready; until then a cold launch
    /// shows the pulsing mark instead of an empty list and spinners.
    var launchReady = false
    @ObservationIgnored var launchPrefetched = false
    /// TikTok and Facebook links seen in bubbles, keyed by canonical link.
    var clips: [String: ClipLoad] = [:]
    /// The message whose clip plays once its download arrives.
    @ObservationIgnored var pendingClipPlay: (chat: String, message: String, link: String)?
    /// Links waiting for one of the two fetch slots.
    @ObservationIgnored var clipQueue: [String] = []
    @ObservationIgnored var activeClips: Set<String> = []
    @ObservationIgnored var backgroundQueue: [BackgroundFetch] = []
    @ObservationIgnored var backgroundDownloads: Set<BackgroundFetch> = []
    @ObservationIgnored var backgroundBytes: UInt64 = 0
    @ObservationIgnored var backgroundRequests = 0
    @ObservationIgnored var recentConversations = ConversationCache()
    @ObservationIgnored var phoneHistory: [String: (complete: Bool, retryAfter: Date)] = [:]
    @ObservationIgnored var gifSearch: Task<Void, Never>?
    var gifQuery = ""
    var gifs: [GifItem] = []
    var gifError: String?
    var gifsLoading = false
    var savedStickers: [String] = []
    var recentStickers: [String] = []
    var stickerPacks: [StickerPack] = []
    var newContactBusy = false
    var voiceSending = false
    let audio = NativeAudio()
    let video = NativeVideo()
    let notifications = LocalNotifications()
    @ObservationIgnored var pendingJump: String?
    @ObservationIgnored var pendingJumpChat: String?
    @ObservationIgnored var jumpRequested = false
    @ObservationIgnored var typingExpiry: DispatchWorkItem?
    @ObservationIgnored var audioRequest = UUID()
    @ObservationIgnored var playedMessages: Set<String> = []
    @ObservationIgnored var draftBeforeEditing: String?
    @ObservationIgnored var demoConversations: [String: [Message]] = [:]
    @ObservationIgnored var composingWork: DispatchWorkItem?
    @ObservationIgnored var lastComposing = Date.distantPast
    var sendReadReceipts: Bool {
        didSet { if !isDemo { defaults.set(sendReadReceipts, forKey: "readReceipts") } }
    }

    let isDemo: Bool
    private let defaults: UserDefaults
    let engine: MessagingEngine
    private let backgroundActivity: BackgroundActivityManaging
    private let diagnostics: ConnectionDiagnostics
    @ObservationIgnored private var root: URL?
    @ObservationIgnored private(set) var engineStarted = false
    @ObservationIgnored var foreground = false
    @ObservationIgnored private var receiptsDisabled = false
    @ObservationIgnored private var requestedAvatars: Set<String> = []
    @ObservationIgnored var phoneRetryAfter = Date.distantPast
    @ObservationIgnored private var suspendWork: DispatchWorkItem?
    @ObservationIgnored private var backgroundTask = UIBackgroundTaskIdentifier.invalid
    @ObservationIgnored private var backgroundGeneration = 0
    @ObservationIgnored private var stoppingBackgroundTasks: [Int: BackgroundActivityCompletion] = [:]
    /// The server has delivered everything queued while this worker was away.
    @ObservationIgnored var caughtUp = false
    /// A background refresh owns the running worker, connected without presence.
    @ObservationIgnored private var refreshing = false

    var connected: Bool { status == "connected" }
    var canPost: Bool { (connected || isDemo) && selectedChat != nil && currentChat?.readOnly != true }
    var receiptsAllowed: Bool { receiptsAllowed(in: selectedChat ?? "") }
    func receiptsAllowed(in chat: String) -> Bool { sendReadReceipts && (chat.hasSuffix("@g.us") || !receiptsDisabled) }
    var currentChat: Chat? { selectedChat.flatMap(chatByID) }
    var connectionLabel: String {
        if isDemo { return "Offline preview" }
        if let syncProgress { return "Syncing history · \(syncProgress)%" }
        switch status {
        case "connected": return "Connected"
        case "suspended": return "Connection paused"
        case "disconnected", "failed": return "Waiting to reconnect"
        case "unlinked", "logged_out": return "Link your account"
        default: return "Connecting…"
        }
    }

    init(demo: Bool = false, defaults: UserDefaults = .standard,
         engine: MessagingEngine = CoreEngine(), backgroundActivity: BackgroundActivityManaging? = nil,
         draftStorage: DraftStorage? = nil) {
        self.isDemo = demo
        self.defaults = defaults
        self.engine = engine
        self.backgroundActivity = backgroundActivity ?? BackgroundActivity()
        self.diagnostics = ConnectionDiagnostics(defaults: defaults)
        self.preferences = defaults.data(forKey: "preferences").flatMap { try? JSONDecoder().decode(Preferences.self, from: $0) } ?? Preferences()
        self.hasSession = demo || defaults.bool(forKey: "hasLinkedSession")
        self.sendReadReceipts = defaults.object(forKey: "readReceipts") as? Bool ?? true
        self.draftStorage = draftStorage
        if demo { root = Self.demoRoot; loadDemo(); restoreDrafts(); chatsLoaded = true; launchReady = true; return }
        if engine is CoreEngine {
            root = try? CoreEngine.storageDirectory()
            // Local snapshots belong to the account announced by the engine.
            // An old unscoped outbox must never become a new account's draft.
            if root == nil {
                draftRecoveryBlocked = true
                error = "Couldn’t open private storage. Draft saving and uploads are paused. Relaunch to retry."
            }
        }
        restoreDrafts()
        notifications.onOpen = { [weak self] id in self?.navigate(to: id) }
        diagnostics.record(.appStarted)
        engine.onEvents = { [weak self] in self?.apply($0) }
        engine.onError = { [weak self] in
            self?.engineStarted = false
            self?.refreshing = false
            self?.diagnostics.record(.engineError)
            self?.error = $0; self?.status = "failed"
            self?.loading = false; self?.fetchingPhone = false; self?.loadingNewer = false
            self?.jumpRequested = false
            self?.pageReplies.removeAll()
            if let self, let id = self.uploadingAttachment { self.failAttachment(id, error: "Connection interrupted. Check this chat before retrying.") }
        }
    }

    func activate() {
        foreground = true
        backgroundQueue.removeAll()
        if engineStarted { pumpClipQueue() }
        backgroundGeneration += 1
        suspendWork?.cancel()
        suspendWork = nil
        finishBackgroundTask()
        guard !isDemo else { return }
        diagnostics.record(.foreground)
        if refreshing {
            // Opened during a background refresh: keep its connection, and
            // announce this device as in use again.
            refreshing = false
            engine.send(["type": "presence", "available": true])
        }
        // Inactive scenes and short app switches leave the worker running.
        // It already archives and delivers updates; reloading here repeats work
        // and flashes a spinner over a conversation that is still current.
        guard !engineStarted else { return }
        do {
            if root == nil { root = try CoreEngine.storageDirectory() }
            guard let root else { return }
            if status == "suspended" || status == "suspending" { status = "connecting" }
            engineStarted = true
            caughtUp = false
            recentConversations.removeAll()
            requestedAvatars.removeAll()
            forgetEngineWork()
            scheduleLaunchTimeout()
            engine.start(root: root)
            // The stopped worker can never answer its outstanding page, phone
            // history or jump requests; the new one is asked again below.
            pageReplies.removeAll()
            fetchingPhone = false; loadingNewer = false; jumpRequested = false
            if let selectedChat {
                loading = true
                if !newerComplete, let anchor = visibleMessageIDs.first ?? messages.first?.id {
                    restoredAnchor = anchor
                    requestPage(["type": "around", "chat": selectedChat, "id": anchor])
                } else {
                    // The latest page is the newest end of the chat.
                    newerComplete = true
                    requestPage(["type": "load", "chat": selectedChat])
                }
            }
        } catch { self.error = "Could not create private storage on this iPhone." }
    }

    func prepareForBackground() {
        flushDrafts()
        guard !isDemo, backgroundTask == .invalid else { return }
        backgroundGeneration += 1
        let generation = backgroundGeneration
        // Acquire the assertion while still in the foreground, before pairing
        // or the scene's inactive -> background transition. Starting it only
        // after backgrounding does not establish a reliable UIKit allowance.
        backgroundTask = backgroundActivity.begin { [weak self] in
            Task { @MainActor in self?.expireBackgroundActivity(generation: generation) }
        }
        diagnostics.record(backgroundTask == .invalid ? .backgroundTaskUnavailable : .backgroundTaskStarted)
    }

    func background() {
        if foreground { backgroundBytes = 0; backgroundRequests = 0 }
        foreground = false
        audioRequest = UUID()
        audio.pauseForBackground()
        video.stop()
        stopComposing()
        guard !isDemo else { return }
        // Fallback for a scene without a preceding inactive notification.
        // An unavailable assertion stops immediately rather than trusting a timer.
        if backgroundTask == .invalid { prepareForBackground() }
        if hasSession { backgroundActivity.scheduleRefresh() }
        diagnostics.record(.background, remaining: backgroundActivity.timeRemaining)
        checkBackgroundBudget(generation: backgroundGeneration)
    }

    private func checkBackgroundBudget(generation: Int) {
        guard generation == backgroundGeneration, !foreground else { return }
        suspendWork?.cancel()
        guard backgroundTask != .invalid,
              let delay = BackgroundActivity.nextCheck(remaining: backgroundActivity.timeRemaining) else {
            suspend(generation: generation)
            return
        }
        let work = DispatchWorkItem { [weak self] in self?.checkBackgroundBudget(generation: generation) }
        suspendWork = work
        DispatchQueue.main.asyncAfter(deadline: .now() + delay, execute: work)
    }

    private func suspend(generation: Int, expired: Bool = false) {
        guard generation == backgroundGeneration else { return }
        guard !foreground else {
            if expired { finishBackgroundTask() }
            return
        }
        suspendWork?.cancel()
        suspendWork = nil
        let task = backgroundTask
        backgroundTask = .invalid
        diagnostics.record(expired ? .backgroundExpired : .backgroundBudgetLow, remaining: backgroundActivity.timeRemaining)
        if !hasSession && (pairingCode != nil || pairingBusy) { pairingInterrupted = true }
        pairingCode = nil
        qr = nil
        pairingBusy = false
        status = "suspending"
        engineStarted = false
        // An unexpected expiration cannot wait for asynchronous shutdown.
        // The normal budget check starts shutdown before this deadline.
        let completion = BackgroundActivityCompletion(activity: backgroundActivity, task: task)
        stoppingBackgroundTasks[generation] = completion
        if expired { completion.end() }
        engine.stop { [weak self] in
            self?.flushDrafts { _ in completion.end() }
            if self == nil { completion.end() }
            if let id = self?.uploadingAttachment { self?.failAttachment(id, error: "Interrupted. Check this chat before retrying.") }
            self?.stoppingBackgroundTasks.removeValue(forKey: generation)
            self?.diagnostics.record(.engineStopped)
            if let self, !self.foreground, generation == self.backgroundGeneration {
                self.status = "suspended"; self.loading = false; self.fetchingPhone = false
                self.pairingCode = nil; self.qr = nil; self.pairingBusy = false
            }
        }
    }

    private func expireBackgroundActivity(generation: Int) {
        if let completion = stoppingBackgroundTasks[generation] {
            // UIKit can revoke the reserved time while the engine is already stopping.
            // End only that assertion, without stopping a newer connection.
            diagnostics.record(.backgroundExpired)
            completion.end()
        } else {
            suspend(generation: generation, expired: true)
        }
    }

    /// The system's background refresh: connect without appearing online, take
    /// what the server queued while the app was closed (archived, with the usual
    /// notifications), then disconnect. Opening the app meanwhile keeps the
    /// connection. iOS decides when this runs; it is not push delivery.
    func refreshInBackground(limit: Duration = BackgroundRefresh.catchUpLimit) async {
        guard !isDemo, hasSession else { return }
        backgroundActivity.scheduleRefresh()
        // A worker still inside the UIKit grace period, or stopping, is not ours.
        guard !foreground, !engineStarted, backgroundTask == .invalid, stoppingBackgroundTasks.isEmpty else { return }
        if root == nil { root = try? CoreEngine.storageDirectory() }
        guard let root else { return }
        backgroundGeneration += 1
        let generation = backgroundGeneration
        diagnostics.record(.refreshStarted)
        refreshing = true
        engineStarted = true
        caughtUp = false
        status = "connecting"
        recentConversations.removeAll()
        requestedAvatars.removeAll()
        forgetEngineWork()
        pageReplies.removeAll()
        fetchingPhone = false; loadingNewer = false; jumpRequested = false
        engine.start(root: root)
        engine.send(["type": "presence", "available": false])
        let clock = ContinuousClock()
        let deadline = clock.now + limit
        func current() -> Bool { generation == backgroundGeneration && refreshing && engineStarted && !foreground }
        while !caughtUp, clock.now < deadline, !Task.isCancelled, current() {
            try? await Task.sleep(for: .milliseconds(250))
        }
        // Pictures, voice messages and linked videos that arrived with the
        // backlog download within the same allowance, so opening finds them.
        while caughtUp, !backgroundWorkDone, clock.now < deadline, !Task.isCancelled, current() {
            try? await Task.sleep(for: .milliseconds(250))
        }
        if caughtUp, !Task.isCancelled, current() { try? await Task.sleep(for: BackgroundRefresh.settle) }
        guard current() else { return }
        diagnostics.record(caughtUp ? .refreshCaughtUp : .refreshTimedOut)
        refreshing = false
        engineStarted = false
        status = "suspending"
        await withCheckedContinuation { (finished: CheckedContinuation<Void, Never>) in
            engine.stop { [weak self] in
                defer { finished.resume() }
                guard let self else { return }
                self.flushDrafts()
                if let id = self.uploadingAttachment { self.failAttachment(id, error: "Interrupted. Check this chat before retrying.") }
                self.diagnostics.record(.engineStopped)
                if !self.foreground, generation == self.backgroundGeneration {
                    self.status = "suspended"; self.loading = false; self.fetchingPhone = false
                }
            }
        }
    }

    private func finishBackgroundTask() {
        if backgroundTask != .invalid {
            backgroundActivity.end(backgroundTask)
            backgroundTask = .invalid
        }
    }

    func canonical(_ chat: String) -> String {
        guard aliases[chat] != nil else { return chat }
        var result = chat
        var seen: Set<String> = []
        while let next = aliases[result], seen.insert(result).inserted { result = next }
        return result
    }

    func open(_ chat: String) {
        let chat = canonical(chat)
        guard selectedChat != chat else { return }
        stopComposing()
        video.stop()
        audioRequest = UUID()
        if let current = selectedChat {
            // A replaced conversation's view closes after this one opens, so
            // finish its private session state here, as close() would.
            rememberConversation(current)
            draftBeforeEditing = nil
            audio.pauseForBackground(); audio.stopPlayback()
        }
        // Replies still owed to an earlier visit must not join this window.
        abandonPageReplies()
        selectedChat = chat
        // An abandoned jump request is retried for this visit.
        if pendingJumpChat != chat { pendingJump = nil; pendingJumpChat = nil } else { jumpRequested = false }
        messages = []
        reply = nil
        editing = nil
        archiveComplete = false
        phoneComplete = phoneHistory[chat]?.complete ?? false
        phoneRetryAfter = phoneHistory[chat]?.retryAfter ?? .distantPast
        fetchingPhone = false
        loadingNewer = false; newerComplete = true; restoredAnchor = nil
        visibleMessageIDs = []; visibleMessageFrames = [:]; messageViewport = .zero; selectionActive = false; loadLatestAfterPage = false
        if isDemo { messages = demoConversations[chat] ?? Self.demoMessages(chat: chat); archiveComplete = true; phoneComplete = true; loading = false; resolveJump(); return }
        if let page = recentConversations.take(chat) {
            messages = page.messages; archiveComplete = page.archiveComplete
            phoneComplete = page.phoneComplete; phoneRetryAfter = page.phoneRetryAfter
            newerComplete = page.newerComplete; restoredAnchor = page.anchor
            loading = false
            resolveJump()
        } else {
            loading = true
            requestPage(["type": "load", "chat": chat])
        }
        markRead()
    }

    func close(_ chat: String) {
        guard selectedChat == canonical(chat) else { return }
        if isDemo { demoConversations[canonical(chat)] = messages }
        else { rememberConversation(canonical(chat)) }
        selectedChat = nil
        abandonPageReplies()
        loadLatestAfterPage = false
        audioRequest = UUID()
        stopComposing(chat: canonical(chat))
        audio.pauseForBackground()
        audio.stopPlayback()
        video.stop()
        messages = []
        reply = nil
        editing = nil
        draftBeforeEditing = nil
        loading = false
        fetchingPhone = false
    }

    func loadOlder() {
        guard let selectedChat, !loading, !loadingNewer, !fetchingPhone, !isDemo else { return }
        if !archiveComplete, let first = messages.first {
            loading = true
            requestPage(["type": "load", "chat": selectedChat, "before": [Int64(first.timestamp), first.id]])
        } else if !archiveComplete {
            loading = true
            requestPage(["type": "load", "chat": selectedChat])
        } else if connected && !phoneComplete && Date() >= phoneRetryAfter {
            fetchingPhone = true
            phoneRetryAfter = Date().addingTimeInterval(30)
            engine.send(["type": "older", "chat": selectedChat])
        }
    }

    func pair(phone: String) {
        let digits = phone.filter(\.isASCII).filter(\.isNumber)
        guard (7...15).contains(digits.count) else { error = "Enter your phone number with its country code."; return }
        prepareForBackground()
        if !isDemo { diagnostics.record(.pairingRequested) }
        pairingInterrupted = false
        pairingBusy = true
        engine.send(["type": "pair", "phone": digits]) { [weak self] accepted in
            if !accepted { self?.pairingBusy = false; self?.error = "The connection is not ready. Try again in a moment." }
        }
    }

    func reconnect() {
        guard !isDemo else { return }
        status = "connecting"
        engine.send(["type": "reconnect"])
    }

    func sendText(_ text: String, completion: @escaping (Bool) -> Void) {
        guard let chat = selectedChat, !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty,
              canPost else { completion(false); return }
        guard text.unicodeScalars.count <= 65_536 else {
            error = "This message is too long. Split it into smaller messages."
            completion(false)
            return
        }
        if let editing {
            submitEdit(editing, text: text, completion: completion)
            return
        }
        drafts[chat] = text
        if isDemo {
            messages.append(Self.sampleMessage(id: UUID().uuidString, chat: chat, text: text, fromMe: true, time: Date().timeIntervalSince1970, status: "pending"))
            drafts[chat] = ""
            draftReplies[chat] = nil
            reply = nil
            completion(true)
            return
        }
        var command: [String: Any] = ["type": "send", "chat": chat, "text": text, "mentions": mentionedIDs(in: text)]
        if let reply { command["quoting"] = reply.id }
        let quotedID = reply?.id
        engine.send(command) { [weak self] accepted in
            guard let self else { return }
            if accepted {
                if self.drafts[chat] == text { self.drafts[chat] = "" }
                if self.reply?.id == quotedID { self.reply = nil }
                if self.draftReplies[chat]?.id == quotedID { self.draftReplies[chat] = nil }
            } else { self.error = "The message was not queued. Your draft is still here." }
            completion(accepted)
        }
    }

    func avatar(_ id: String) {
        let id = canonical(id)
        guard !isDemo, engineStarted, requestedAvatars.insert(id).inserted else { return }
        engine.send(["type": "avatar", "id": id]) { [weak self] accepted in
            if !accepted { self?.requestedAvatars.remove(id) }
        }
    }

    func avatarURL(_ id: String, full: Bool = false) -> URL? {
        let id = canonical(id)
        // A downloaded refresh can replace the same filename. Its revision
        // invalidates the row even when the path string has not changed.
        let state = identity(id)
        _ = state.revision
        return localURL((full ? state.fullAvatar : nil) ?? state.avatar)
    }

    func download(_ message: Message) {
        guard !isDemo, connected, message.mediaState != "downloading" else { return }
        if let index = messages.firstIndex(where: { $0.id == message.id }) { messages[index].mediaState = "downloading" }
        engine.send(["type": "download", "chat": message.chat, "message": message.id])
    }

    func localURL(_ path: String?) -> URL? {
        guard let path, let root else { return nil }
        return MediaFiles.scoped(path, root: root)
    }

    private func markRead() {
        guard foreground, let selectedChat, !isDemo else { return }
        let allowed = sendReadReceipts && (currentChat?.kind == "group" || !receiptsDisabled)
        engine.send(["type": "read", "chat": selectedChat, "receipts": allowed])
    }

    func apply(_ events: [CoreEvent]) {
        var chatUpdates: [String: Chat] = [:]
        var portraitUpdates: [CoreEvent] = []
        func flushChats() {
            guard !chatUpdates.isEmpty else { return }
            chats = OrderedUpdates.merge(chats, Array(chatUpdates.values)) { $0.pinned != $1.pinned ? $0.pinned : ($0.timestamp == $1.timestamp ? $0.id < $1.id : $0.timestamp > $1.timestamp) }
            chatUpdates.removeAll(keepingCapacity: true)
        }
        func flushPortraits() {
            guard !portraitUpdates.isEmpty else { return }
            applyPortraits(portraitUpdates); portraitUpdates.removeAll(keepingCapacity: true)
        }
        for event in CoreEvent.coalescing(events) {
            if event.type == "avatar" { flushChats(); portraitUpdates.append(event); continue }
            flushPortraits()
            // Update lookup records immediately for notifications/read privacy, but
            // merge the displayed collection once. All other events are barriers.
            if !["chats", "incoming", "messages"].contains(event.type) || event.requested == true { flushChats() }
            // The worker archives all changes. Drop an inactive snapshot when its
            // contents change so a later open cannot revive deleted/edited data.
            if ["messages", "message", "deleted", "media", "older", "newer", "around"].contains(event.type),
               let id = (event.chat ?? event.message?.chat).map(canonical), id != selectedChat {
                recentConversations.remove(id)
                prefetchRetryAfter[id] = nil
            }
            // Every page reply takes its ticket, whichever chat it is for.
            if (event.type == "messages" && event.requested == true) || ["around", "newer", "load_failed"].contains(event.type) {
                if let chat = pageReplies.first?.prefetch {
                    pageReplies.removeFirst()
                    finishPrefetch(chat, event)
                    continue
                }
                guard consumePageReply() else { continue }
            }
            switch event.type {
            case "link":
                // A code queued before shutdown no longer belongs to a live
                // connection. Do not put it back on the pairing screen.
                if (status == "suspending" || status == "suspended") && event.status == "unlinked" { continue }
                status = event.status ?? "failed"
                if !isDemo {
                    diagnostics.record(ConnectionDiagnostics.Stage(rawValue: status) ?? .unknownLinkState)
                    if event.code != nil { diagnostics.record(.codeReady) }
                }
                qr = event.qr
                pairingCode = event.code
                if event.code != nil { pairingInterrupted = false }
                if event.code != nil || status != "unlinked" { pairingBusy = false }
                if status == "connected" {
                    pairingInterrupted = false
                    if foreground { finishBackgroundTask() }
                    hasSession = true
                    defaults.set(true, forKey: "hasLinkedSession")
                    requestedAvatars = []
                    markRead()
                    pumpAttachments()
                } else if status == "unlinked" || status == "logged_out" {
                    if !isDemo { backgroundActivity.cancelRefresh() }
                    if engine is CoreEngine {
                        flushDrafts()
                        draftStorage = nil
                    }
                    clearMemoryCaches()
                    phoneHistory.removeAll()
                    hasSession = false
                    defaults.set(false, forKey: "hasLinkedSession")
                    chats = []; messages = []; selectedChat = nil; drafts = [:]; reply = nil
                    draftReplies = [:]; outgoingAttachments = []; uploadingAttachment = nil
                    if status == "logged_out" {
                        navigation = []; editing = nil; attachments = [:]; audio.discardRecording(); audio.stopPlayback(); video.stop()
                        MediaFiles.clear()
                        contacts = []; contactNames = [:]; avatars = [:]; fullAvatars = [:]; avatarRevisions = [:]; aliases = [:]
                        searchHits = []; searchQuery = ""; searching = false
                        typing = [:]; typingExpiry?.cancel(); presence = [:]
                        pendingJump = nil; pendingJumpChat = nil; scrollTarget = nil; draftBeforeEditing = nil
                        audioRequest = UUID(); playedMessages = []
                        accountID = nil; accountName = "Your account"; accountAbout = nil
                        gifSearch?.cancel(); gifSearch = nil; gifsLoading = false
                        gifs = []; gifQuery = ""; savedStickers = []; recentStickers = []; stickerPacks = []
                        clips = [:]; pendingClipPlay = nil
                        forgetEngineWork()
                        if !isDemo, let root { engine.clearTransientMedia(root: root); notifications.clear() }
                    }
                }
                if status == "failed" { error = event.detail ?? "Could not connect to WhatsApp." }
            case "caught_up": caughtUp = true
            case "me":
                if engine is CoreEngine, let root, let account = event.id,
                   PhoneCore.address(account) == 1, account.hasSuffix("@s.whatsapp.net"),
                   draftStorage?.account != account {
                    flushDrafts()
                    draftStorage = DraftStorage(root: root, account: account)
                    restoreDrafts()
                }
                accountName = event.name ?? "Your account"; accountID = event.id; accountAbout = event.about
            case "chats":
                if !chatsLoaded { chatsLoaded = true }
                // The worker re-emits unchanged rows (such as a read echo);
                // skip them so the chat list is not rebuilt for nothing.
                for chat in event.chats ?? [] where chatsByID[chat.id] != chat {
                    if chatsByID[chat.id]?.timestamp != chat.timestamp { prefetchRetryAfter[chat.id] = nil }
                    chatUpdates[chat.id] = chat
                    chatsByID[chat.id] = chat
                    let state = identity(chat.id)
                    if state.chat != chat { state.chat = chat }
                    if state.chatName != chat.name { state.chatName = chat.name }
                }
            case "messages":
                guard event.chat.map(canonical) == selectedChat else { continue }
                let incoming = event.messages ?? []
                if !newerComplete, event.requested != true,
                   incoming.contains(where: { $0.fromMe && $0.status == "pending" }) {
                    loadLatest(); continue
                }
                // Live messages beyond an older window are already in SQLite;
                // do not join two non-contiguous ranges and skip the gap.
                let accepted = !newerComplete && event.requested != true
                    ? incoming.filter { update in messages.contains { $0.id == update.id } } : incoming
                messages = ConversationMessages.merge(messages, accepted.map { message in
                    var message = message; message.chat = canonical(message.chat); return message
                })
                if event.requested == true {
                    loading = false
                    archiveComplete = event.complete ?? false
                    if messages.isEmpty && archiveComplete { loadOlder() }
                    resolveJump()
                }
                trimConversation(towardOlder: event.older == true)
                // Opening already marked the chat read. Pages and our own sends
                // need no new read unless something is still unread.
                if (event.requested != true && event.older != true && incoming.contains(where: { !$0.fromMe }))
                    || (currentChat?.unread ?? 0) > 0 { markRead() }
            case "around":
                guard event.chat.map(canonical) == selectedChat else { continue }
                messages = event.messages ?? []; loading = false; loadingNewer = false
                archiveComplete = event.complete ?? false; newerComplete = event.more != true
                resolveJump()
            case "newer":
                guard event.chat.map(canonical) == selectedChat, loadingNewer else { continue }
                messages = ConversationMessages.merge(messages, event.messages ?? [])
                newerComplete = event.complete ?? false; loadingNewer = false
                trimConversation(towardOlder: false)
            case "message":
                if var message = event.message, canonical(message.chat) == selectedChat,
                   let index = messages.firstIndex(where: { $0.id == message.id }) {
                    message.chat = canonical(message.chat)
                    if messages[index] != message {
                        if messages[index].timestamp == message.timestamp { messages[index] = message }
                        else { messages = ConversationMessages.merge(messages, [message]) }
                    }
                }
            case "load_failed":
                if event.chat.map(canonical) == selectedChat {
                    loading = false; loadingNewer = false
                    pendingJump = nil; pendingJumpChat = nil; jumpRequested = false
                    error = event.detail ?? "Could not load this chat."
                }
            case "merged":
                guard let from = event.from, let into = event.into else { continue }
                // Each new worker replays every known alias. Only a new mapping
                // or state still keyed by the alias needs to move.
                if aliases[from] == into, chatsByID[from] == nil, selectedChat != from,
                   drafts[from] == nil, draftReplies[from] == nil, attachments[from] == nil,
                   !outgoingAttachments.contains(where: { $0.chat == from }),
                   !navigation.contains(from), pendingJumpChat != from { continue }
                recentConversations.remove(from); recentConversations.remove(into)
                prefetchRetryAfter[from] = nil; prefetchRetryAfter[into] = nil
                phoneHistory.removeValue(forKey: from); phoneHistory.removeValue(forKey: into)
                mergeIdentity(from: from, into: into)
                if aliases[from] != into { aliases[from] = into }
                if let quote = draftReplies.removeValue(forKey: from), draftReplies[into] == nil { draftReplies[into] = quote }
                for index in outgoingAttachments.indices where outgoingAttachments[index].chat == from { outgoingAttachments[index].chat = into }
                if chatsByID[from] != nil { chats.removeAll { $0.id == from } }
                if let draft = drafts.removeValue(forKey: from), drafts[into, default: ""].isEmpty { drafts[into] = draft }
                if let pending = attachments.removeValue(forKey: from) { attachments[into, default: []].append(contentsOf: pending) }
                navigation = navigation.map { $0 == from ? into : $0 }
                if pendingJumpChat == from { pendingJumpChat = into }
                if selectedChat == from {
                    selectedChat = into
                    if var quote = reply { quote.chat = into; reply = quote }
                    if var edited = editing { edited.chat = into; editing = edited }
                    if isDemo {
                        messages = messages.map { var message = $0; message.chat = into; return message }
                    } else {
                        // The merged chat can hold rows on either side of this window.
                        // Reload it around the same row (the worker kept its id)
                        // rather than joining the latest page across a gap.
                        abandonPageReplies()
                        let anchor = newerComplete ? nil : (visibleMessageIDs.first ?? messages.first?.id)
                        messages = []; visibleMessageIDs = []; visibleMessageFrames = [:]; messageViewport = .zero
                        archiveComplete = false; loadingNewer = false; loadLatestAfterPage = false; jumpRequested = false
                        loading = true
                        if let anchor {
                            restoredAnchor = anchor
                            requestPage(["type": "around", "chat": into, "id": anchor])
                        } else {
                            newerComplete = true; restoredAnchor = nil
                            requestPage(["type": "load", "chat": into])
                        }
                    }
                }
            case "deleted":
                if event.chat.map(canonical) == selectedChat { messages.removeAll { $0.id == event.id } }
            case "contacts":
                var byID = Dictionary(contacts.map { ($0.id, $0) }, uniquingKeysWith: { _, last in last })
                for contact in event.contacts ?? [] { byID[contact.id] = contact }
                contacts = Array(byID.values)
                var names = contactNames
                for contact in event.contacts ?? [] { if let name = contact.name { names[contact.id] = name } }
                if contactNames != names { contactNames = names }
            case "search":
                if event.query == searchQuery { searchHits = event.messages ?? []; searching = false }
            case "typing":
                if let chat = event.chat.map(canonical), let id = event.id {
                    typing[chat, default: [:]][id] = event.composing == true ? Date().addingTimeInterval(12) : nil
                    scheduleTypingExpiry()
                }
            case "presence":
                if let id = event.id { presence[canonical(id)] = (event.online == true, event.lastSeen) }
            case "contact_ready":
                newContactBusy = false
                if let id = event.id {
                    engine.send(["type": "ensure", "chat": id, "name": event.name ?? displayName(id)])
                    navigate(to: id)
                }
            case "gifs":
                if event.query == gifQuery { gifs = event.gifs ?? []; gifError = event.detail; gifsLoading = false }
            case "stickers":
                savedStickers = event.saved ?? []; recentStickers = event.recent ?? []; stickerPacks = event.packs ?? []
            case "incoming":
                if let message = event.message { prefetchInBackground(message) }
                if let message = event.message, preferences.notifications, !isDemo,
                   (!foreground || selectedChat != canonical(message.chat)),
                   chatByID(message.chat)?.muted != true {
                    notifications.show(message, name: chatByID(message.chat)?.name ?? displayName(message.sender))
                }
            case "media":
                if let chat = event.chat, let id = event.id { finishBackgroundDownload(chat: chat, id: id) }
                if event.chat.map(canonical) == selectedChat, let index = messages.firstIndex(where: { $0.id == event.id }) {
                    messages[index].mediaPath = event.path
                    messages[index].mediaState = event.path == nil ? "failed" : "idle"
                    messages[index].mediaError = event.detail
                }
            case "attachment": finishAttachment(event)
            case "clip": finishClip(event)
            case "sync":
                syncProgress = event.active == true ? 0 : nil
                if !isDemo { diagnostics.record(event.active == true ? .syncStarted : .syncFinished) }
            case "progress": syncProgress = event.progress
            case "older":
                if let chat = event.chat.map(canonical) {
                    phoneHistory[chat] = (event.more == false, phoneHistory[chat]?.retryAfter ?? .distantPast)
                }
                if event.chat.map(canonical) == selectedChat {
                    fetchingPhone = false
                    phoneComplete = event.more == false
                    // A chunk can archive more than the worker's 500-row reply,
                    // or arrive after its request timed out. Page SQLite again.
                    archiveComplete = false
                }
            case "privacy": receiptsDisabled = event.disabled ?? true
            case "error", "info":
                error = event.detail; pairingBusy = false
                newContactBusy = false
                if !isDemo && event.type == "error" { diagnostics.record(.updateError) }
            default: break
            }
            if loadLatestAfterPage && !loading && !loadingNewer { loadLatest() }
        }
        flushPortraits(); flushChats()
        if chatsLoaded { schedulePrefetch() }
        checkLaunchReady()
    }
}
