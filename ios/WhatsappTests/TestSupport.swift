import XCTest
@testable import Whatsapp

extension XCTestCase {
    func isolatedDefaults() -> UserDefaults {
        let suite = "WhatsappTests-\(UUID())"
        let defaults = UserDefaults(suiteName: suite)!
        addTeardownBlock { UserDefaults(suiteName: suite)?.removePersistentDomain(forName: suite) }
        return defaults
    }
}

/// Observation callbacks can run outside the test's actor.
final class ChangeFlag: @unchecked Sendable {
    private let lock = NSLock()
    private var changed = false
    var value: Bool { lock.withLock { changed } }
    func set() { lock.withLock { changed = true } }
}

/// Offline store fixture. Lifecycle tests have their own engine with delayed shutdown.
final class RecordingEngine: MessagingEngine {
    var onEvents: (([CoreEvent]) -> Void)?
    var onError: ((String) -> Void)?
    var onSend: (([String: Any]) -> Void)?
    var commands: [[String: Any]] = []
    var types: [String] { commands.map { $0["type"] as? String ?? "" } }
    var loads: Int { types.filter { $0 == "load" }.count }
    var accept = true
    var audioCallbacks: [(URL?) -> Void] = []

    func start(root: URL) {}
    func drain() {}
    func stop(completion: @escaping () -> Void) { completion() }

    func send(_ command: [String: Any], completion: ((Bool) -> Void)?) {
        commands.append(command)
        onSend?(command)
        completion?(accept)
    }

    func prepareAudio(_ url: URL, completion: @escaping (URL?) -> Void) {
        audioCallbacks.append(completion)
    }
}
