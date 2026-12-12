import BackgroundTasks
import UIKit

@MainActor
protocol BackgroundActivityManaging: AnyObject {
    var timeRemaining: TimeInterval { get }
    func begin(expiration: @escaping @Sendable () -> Void) -> UIBackgroundTaskIdentifier
    func end(_ task: UIBackgroundTaskIdentifier)
    func scheduleRefresh()
    func cancelRefresh()
}

@MainActor
final class BackgroundActivity: BackgroundActivityManaging {
    var timeRemaining: TimeInterval { UIApplication.shared.backgroundTimeRemaining }

    func begin(expiration: @escaping @Sendable () -> Void) -> UIBackgroundTaskIdentifier {
        UIApplication.shared.beginBackgroundTask(withName: "Finish WhatsApp activity", expirationHandler: expiration)
    }

    func end(_ task: UIBackgroundTaskIdentifier) { UIApplication.shared.endBackgroundTask(task) }
    func scheduleRefresh() { BackgroundRefresh.schedule() }
    func cancelRefresh() { BackgroundRefresh.cancel() }

    /// Allowance kept back for stopping the worker and its completion callback.
    /// A stop normally takes tens of milliseconds; the bot's five-second and
    /// the runtime's three-second limits are only reached when the network
    /// hangs, and then the expiration handler ends the assertion on time.
    /// Reserving those eight seconds cost every short app switch its
    /// connection: iOS can grant as little as five seconds in all.
    static let shutdownReserve: TimeInterval = 3

    static func nextCheck(remaining: TimeInterval) -> TimeInterval? {
        // Recheck the changing UIKit allowance each second until only the
        // reserve is left. Infinity is not a fixed budget.
        guard !remaining.isNaN, remaining > shutdownReserve else { return nil }
        return min(1, remaining - shutdownReserve)
    }
}

@MainActor
final class BackgroundActivityCompletion {
    private let activity: BackgroundActivityManaging
    private var task: UIBackgroundTaskIdentifier

    init(activity: BackgroundActivityManaging, task: UIBackgroundTaskIdentifier) {
        self.activity = activity
        self.task = task
    }

    func end() {
        guard task != .invalid else { return }
        let ending = task
        task = .invalid
        activity.end(ending)
    }
}

/// Opportunistic catch-up while the app is closed. iOS decides when (and
/// whether) the task runs, from usage, battery and the Background App Refresh
/// setting; there is no push, so this narrows the gap rather than closing it.
enum BackgroundRefresh {
    static let identifier = "org.erlin.whatsapp.ios.refresh"
    /// The earliest next attempt. iOS usually waits longer.
    static let interval: TimeInterval = 15 * 60
    /// Time to wait for the offline backlog. iOS allows about 30 seconds in
    /// all, and stopping the worker can take eight of them.
    static let catchUpLimit: Duration = .seconds(18)
    /// Lets receipts for the drained backlog leave before disconnecting.
    static let settle: Duration = .milliseconds(1500)

    /// The same catch-up as a `BGProcessingTask`, which iOS runs while the
    /// phone charges and sits idle (usually overnight) and more reliably than
    /// refreshes, so the first open after it has little left to sync.
    static let chargingIdentifier = "org.erlin.whatsapp.ios.charging"
    /// Its earliest start; iOS then waits for power and an idle moment.
    static let chargingInterval: TimeInterval = 60 * 60
    /// Processing tasks get minutes rather than seconds: room for a longer
    /// backlog and its attachments, well inside that allowance.
    static let chargingCatchUpLimit: Duration = .seconds(60)

    static func schedule(after interval: TimeInterval = interval) {
        let request = BGAppRefreshTaskRequest(identifier: identifier)
        request.earliestBeginDate = Date(timeIntervalSinceNow: interval)
        // Replaces an earlier request with the same identifier. Fails in the
        // simulator and when Background App Refresh is off; neither is an error.
        try? BGTaskScheduler.shared.submit(request)
        let charging = BGProcessingTaskRequest(identifier: chargingIdentifier)
        charging.requiresExternalPower = true
        charging.requiresNetworkConnectivity = true
        charging.earliestBeginDate = Date(timeIntervalSinceNow: chargingInterval)
        try? BGTaskScheduler.shared.submit(charging)
    }

    static func cancel() {
        BGTaskScheduler.shared.cancel(taskRequestWithIdentifier: identifier)
        BGTaskScheduler.shared.cancel(taskRequestWithIdentifier: chargingIdentifier)
    }

    /// Runs `catchUp` for the charging task. SwiftUI's `backgroundTask` covers
    /// only app refresh, so this registers with BGTaskScheduler directly; it
    /// must happen before launch finishes (the App's init). Expiration cancels
    /// the catch-up, which then disconnects before the task is completed.
    static func registerCharging(_ catchUp: @escaping @MainActor () async -> Void) {
        BGTaskScheduler.shared.register(forTaskWithIdentifier: chargingIdentifier, using: .main) { task in
            MainActor.assumeIsolated {
                let work = Task { @MainActor in await catchUp() }
                task.expirationHandler = { work.cancel() }
                Task { @MainActor in
                    await work.value
                    task.setTaskCompleted(success: !work.isCancelled)
                }
            }
        }
    }
}
