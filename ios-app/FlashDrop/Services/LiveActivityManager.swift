import ActivityKit
import Foundation
import UIKit

@MainActor
final class LiveActivityManager {
    private var currentActivity: Activity<FlashDropActivityAttributes>?
    private var lastUpdateAt: Date = .distantPast
    private var resetTask: Task<Void, Never>?

    init() {
        currentActivity = Activity<FlashDropActivityAttributes>.activities.first
    }

    var isSupportedAndEnabled: Bool {
        ActivityAuthorizationInfo().areActivitiesEnabled
    }

    func syncPinned(pcName: String?, enabled: Bool) {
        if !enabled {
            resetTask?.cancel()
            endAllImmediately()
            return
        }
        guard let pcName else { return }
        let state = FlashDropActivityAttributes.ContentState(
            direction: .ready,
            headline: "Ready for Wi-Fi drop",
            pcName: pcName,
            progress: 0,
            speedMbps: 0,
            completedCount: 0,
            totalCount: 0,
            detailText: "Tap or expand notch to send"
        )
        upsert(state: state, force: true)
    }

    func updateTransfer(
        direction: FlashTransferDirection,
        headline: String,
        pcName: String,
        progress: Double,
        speedMbps: Double,
        completedCount: Int,
        totalCount: Int,
        detailText: String = "",
        force: Bool = false
    ) {
        resetTask?.cancel()
        let state = FlashDropActivityAttributes.ContentState(
            direction: direction,
            headline: headline,
            pcName: pcName,
            progress: min(max(progress, 0), 1),
            speedMbps: speedMbps,
            completedCount: completedCount,
            totalCount: totalCount,
            detailText: detailText
        )
        upsert(state: state, force: force)
    }

    func schedulePostTransferCleanup(pcName: String?, pinEnabled: Bool) {
        resetTask?.cancel()
        resetTask = Task {
            try? await Task.sleep(nanoseconds: 3_500_000_000)
            guard !Task.isCancelled else { return }
            if pinEnabled, let pcName {
                syncPinned(pcName: pcName, enabled: true)
            } else {
                endAllImmediately()
            }
        }
    }

    private func upsert(state: FlashDropActivityAttributes.ContentState, force: Bool) {
        guard isSupportedAndEnabled else { return }

        let now = Date()
        if !force && now.timeIntervalSince(lastUpdateAt) < 0.25 {
            return
        }
        lastUpdateAt = now

        if let existing = currentActivity ?? Activity<FlashDropActivityAttributes>.activities.first {
            currentActivity = existing
            let content = ActivityContent(state: state, staleDate: nil)
            Task {
                await existing.update(content)
            }
            return
        }

        // Requesting a brand-new Live Activity requires the app to be active in foreground
        guard UIApplication.shared.applicationState == .active else { return }
        let attrs = FlashDropActivityAttributes(sessionID: UUID().uuidString)
        let content = ActivityContent(state: state, staleDate: nil)
        do {
            let activity = try Activity<FlashDropActivityAttributes>.request(
                attributes: attrs,
                content: content,
                pushType: nil
            )
            currentActivity = activity
        } catch {
            // Gracefully ignore when sideload profile lacks Live Activity runtime support
        }
    }

    private func endAllImmediately() {
        let activities = Activity<FlashDropActivityAttributes>.activities
        currentActivity = nil
        for act in activities {
            Task {
                await act.end(nil, dismissalPolicy: .immediate)
            }
        }
    }
}
