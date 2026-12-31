import Foundation

protocol MessagingEngine: AnyObject {
    var onEvents: (([CoreEvent]) -> Void)? { get set }
    var onError: ((String) -> Void)? { get set }
    func start(root: URL)
    func drain()
    func send(_ command: [String: Any], completion: ((Bool) -> Void)?)
    func stop(completion: @escaping () -> Void)
    func prepareAudio(_ url: URL, completion: @escaping (URL?) -> Void)
    func clearTransientMedia(root: URL)
}

extension MessagingEngine {
    func send(_ command: [String: Any]) { send(command, completion: nil) }
    func prepareAudio(_ url: URL, completion: @escaping (URL?) -> Void) { completion(nil) }
    func clearTransientMedia(root: URL) {}
}

/// The protocol adapter is process-wide. Its handle, archive and all Blood
/// calls stay on one serial queue. Never log event or command payloads.
final class CoreEngine: MessagingEngine, @unchecked Sendable {
    private let queue = DispatchQueue(label: "org.erlin.whatsapp.ios.engine", qos: .userInitiated)
    private var session: PhoneSession?
    // Main queue only. A command retains the account visible when it was made.
    private var displayedAccount: String?
    private var timer: DispatchSourceTimer?
    var onEvents: (([CoreEvent]) -> Void)?
    var onError: ((String) -> Void)?

    static func storageDirectory() throws -> URL {
        var root = try FileManager.default.url(for: .applicationSupportDirectory, in: .userDomainMask,
                                               appropriateFor: nil, create: true).appendingPathComponent("Whatsapp/Blood", isDirectory: true)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true,
            attributes: [.posixPermissions: 0o700, .protectionKey: FileProtectionType.completeUntilFirstUserAuthentication])
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        try root.setResourceValues(values)
        return root
    }

    static func survivesStop(_ event: CoreEvent) -> Bool {
        if event.type == "link" && event.status == "logged_out" { return true }
        if event.type == "messages" { return event.requested != true }
        return !["link", "sync", "progress", "around", "newer", "load_failed", "audio", "caught_up"].contains(event.type)
    }

    func start(root: URL) {
        queue.async { [self] in
            guard self.session == nil else { self.poll(); return }
            do {
                let session = PhoneSession(root: root)
                self.session = session
                try session.start()
                self.publish(session)
                let timer = DispatchSource.makeTimerSource(queue: self.queue)
                timer.schedule(deadline: .now(), repeating: .milliseconds(200), leeway: .milliseconds(50))
                timer.setEventHandler { [weak self] in self?.poll() }
                self.timer = timer
                timer.resume()
            } catch { self.fail() }
        }
    }

    func drain() { queue.async { self.poll() } }

    private func publish(_ session: PhoneSession, stopping: Bool = false) {
        guard !session.events.isEmpty else { return }
        let events = stopping ? session.events.filter(Self.survivesStop) : session.events
        session.events.removeAll(keepingCapacity: true)
        let prepared = CachedMedia.prepare(events, root: session.archive?.root ?? session.root)
        DispatchQueue.main.async {
            for event in prepared {
                if event.type == "me" { self.displayedAccount = event.id }
                if event.type == "link" && ["logged_out", "unlinked"].contains(event.status) {
                    self.displayedAccount = nil
                }
            }
            self.onEvents?(prepared)
        }
    }

    private func poll() {
        guard let session else { return }
        do {
            let more = try session.poll()
            publish(session)
            if more { queue.async { [weak self] in self?.poll() } }
        } catch { fail() }
    }

    func send(_ command: [String: Any], completion: ((Bool) -> Void)? = nil) {
        dispatchPrecondition(condition: .onQueue(.main))
        let owner = displayedAccount
        queue.async {
            var accepted = false
            if let session = self.session {
                do {
                    accepted = try session.submit(command, owner: owner)
                    try session.flush()
                    self.publish(session)
                } catch { self.fail() }
            }
            DispatchQueue.main.async { completion?(accepted) }
        }
    }

    func stop(completion: @escaping () -> Void) {
        queue.async {
            self.timer?.cancel()
            self.timer = nil
            if let session = self.session {
                do {
                    try session.close()
                    self.publish(session, stopping: true)
                } catch { self.fail() }
                self.session = nil
            }
            DispatchQueue.main.async(execute: completion)
        }
    }

    func prepareAudio(_ url: URL, completion: @escaping (URL?) -> Void) {
        queue.async {
            let ready = self.session?.archive.flatMap { CachedMedia.readableFile(url, root: $0.root) }
            DispatchQueue.main.async { completion(ready) }
        }
    }

    func clearTransientMedia(root: URL) {
        queue.async { AttachmentImport.clearTransientMedia(root: root) }
    }

    private func fail() {
        timer?.cancel()
        timer = nil
        try? session?.close()
        session = nil
        DispatchQueue.main.async { self.onError?("Could not read the private message store. Reopen the app to reconnect.") }
    }
}
