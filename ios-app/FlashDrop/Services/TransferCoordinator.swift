import Combine
import Foundation
import Photos
import SwiftUI

enum ReceiveStatus: Equatable {
    case available
    case downloading(progress: Double, mbps: Double)
    case saved
    case failed(String)
}

enum DeepLinkPickerRoute: Equatable {
    case photos
    case files
}

@MainActor
final class ReceivedItem: ObservableObject, Identifiable {
    let id: String
    let remoteItem: FlashStreamClient.RemoteOutgoingItem
    let fileName: String
    let fileSize: UInt64

    @Published var localURL: URL?
    @Published var status: ReceiveStatus
    @Published var savedToPhotos: Bool = false

    init(remoteItem: FlashStreamClient.RemoteOutgoingItem) {
        self.id = remoteItem.id
        self.remoteItem = remoteItem
        self.fileName = remoteItem.fileName
        self.fileSize = remoteItem.fileSize
        self.status = .available
    }

    var isMediaFile: Bool {
        let ext = (fileName as NSString).pathExtension.lowercased()
        return Self.imageExtensions.contains(ext) || Self.videoExtensions.contains(ext)
    }

    var isVideoFile: Bool {
        let ext = (fileName as NSString).pathExtension.lowercased()
        return Self.videoExtensions.contains(ext)
    }

    var formattedSize: String {
        ByteCountFormatter.string(fromByteCount: Int64(fileSize), countStyle: .file)
    }

    private static let imageExtensions: Set<String> = ["jpg", "jpeg", "png", "heic", "heif", "gif", "webp", "dng", "tiff"]
    private static let videoExtensions: Set<String> = ["mov", "mp4", "m4v", "3gp"]
}

@MainActor
final class TransferCoordinator: ObservableObject {
    let discovery = DiscoveryManager()
    let liveActivity = LiveActivityManager()

    @Published var sendQueue: [TransferItem] = []
    @Published var receivedItems: [ReceivedItem] = []

    @Published var isSending = false
    @Published var isReceiving = false
    @Published var isCheckingPC = false
    @Published var pcOutboxStatus = "Drop files on your PC's FlashDrop dashboard to send them straight to this iPhone."
    @Published var liveMbps: Double = 0
    @Published var lastErrorMessage: String?
    @Published var pendingPickerRoute: DeepLinkPickerRoute?

    @Published var autoSendOnPick = true
    @Published var autoReceiveFromPC = true
    @Published var autoSaveMediaToPhotos = false
    @Published var pinToDynamicIsland = true {
        didSet {
            if !isSending && !isReceiving {
                liveActivity.syncPinned(pcName: discovery.selectedPC?.name, enabled: pinToDynamicIsland)
            }
        }
    }

    private var monitorTask: Task<Void, Never>?
    private var pcObserver: AnyCancellable?
    private var activePullIds: Set<String> = []
    private var completedPullIds: Set<String> = []
    private var isSendLoopScheduled = false

    var receivedDirectory: URL {
        let docs = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask).first!
        return docs.appendingPathComponent("FlashDrop", isDirectory: true)
    }

    func start() {
        try? FileManager.default.createDirectory(at: receivedDirectory, withIntermediateDirectories: true)
        pcObserver = discovery.$selectedPC.sink { [weak self] pc in
            guard let self else { return }
            if !self.isSending && !self.isReceiving {
                self.liveActivity.syncPinned(pcName: pc?.name, enabled: self.pinToDynamicIsland)
            }
        }
        discovery.start()
        startReceiveMonitor()
    }

    func handleDeepLink(_ url: URL) {
        guard url.scheme == "flashdrop" else { return }
        switch url.host {
        case "pick-photos":
            pendingPickerRoute = .photos
        case "pick-files":
            pendingPickerRoute = .files
        default:
            break
        }
    }

    func syncDynamicIslandIfIdle() {
        guard !isSending && !isReceiving else { return }
        liveActivity.syncPinned(pcName: discovery.selectedPC?.name, enabled: pinToDynamicIsland)
    }

    func enqueueOutgoing(_ item: TransferItem) {
        sendQueue.insert(item, at: 0)
        if autoSendOnPick {
            scheduleSendIfNeeded()
        }
    }

    func sendQueuedNow() {
        scheduleSendIfNeeded()
    }

    func clearFinishedSent() {
        sendQueue.removeAll { $0.status.isFinished }
    }

    func retryFailed() {
        for item in sendQueue {
            if case .failed = item.status {
                item.status = .queued
                item.bytesSent = 0
            }
        }
        scheduleSendIfNeeded()
    }

    func checkPCOutboxNow(manual: Bool = false) async {
        guard let pc = discovery.selectedPC else {
            if manual {
                pcOutboxStatus = "No PC connected on Wi-Fi yet. Tap Refresh or Scan QR."
            }
            return
        }
        if manual {
            isCheckingPC = true
            pcOutboxStatus = "Checking \(pc.name) (\(pc.host))..."
        }
        defer {
            if manual { isCheckingPC = false }
        }

        do {
            let remoteList = try await FlashStreamClient.listOutgoing(on: pc)
            var newlyFound = 0
            for remote in remoteList {
                guard !completedPullIds.contains(remote.id) else { continue }
                if !receivedItems.contains(where: { $0.id == remote.id }) {
                    let rec = ReceivedItem(remoteItem: remote)
                    receivedItems.insert(rec, at: 0)
                    newlyFound += 1
                }
            }
            if manual {
                if remoteList.isEmpty {
                    pcOutboxStatus = "Checked \(pc.name) — no files queued on PC."
                } else {
                    pcOutboxStatus = "Found \(remoteList.count) file(s) from \(pc.name) (\(newlyFound) new)."
                }
            }
            if autoReceiveFromPC {
                for rec in receivedItems where rec.status == .available {
                    await downloadFromPC(rec)
                }
            }
        } catch {
            if manual {
                pcOutboxStatus = "Could not reach \(pc.name) at \(pc.host): \(error.localizedDescription)"
                discovery.markUnreachable(pc)
            }
        }
    }

    func downloadFromPC(_ item: ReceivedItem) async {
        guard let pc = discovery.selectedPC else { return }
        guard !activePullIds.contains(item.id) else { return }
        activePullIds.insert(item.id)
        isReceiving = true

        liveActivity.updateTransfer(
            direction: .receiving,
            headline: item.fileName,
            pcName: pc.name,
            progress: 0,
            speedMbps: 0,
            completedCount: 0,
            totalCount: 1,
            detailText: item.formattedSize,
            force: true
        )

        defer {
            activePullIds.remove(item.id)
            isReceiving = !activePullIds.isEmpty
            if !isReceiving && !isSending {
                liveMbps = 0
            }
        }

        item.status = .downloading(progress: 0, mbps: 0)
        do {
            let finalURL = try await FlashStreamClient.pullOutgoingItem(
                item.remoteItem,
                from: pc,
                into: receivedDirectory
            ) { [weak self, weak item] receivedBytes, mbps in
                guard let self, let item else { return }
                let pct = item.fileSize > 0 ? min(1.0, Double(receivedBytes) / Double(item.fileSize)) : 1.0
                item.status = .downloading(progress: pct, mbps: mbps)
                self.liveMbps = mbps
                self.liveActivity.updateTransfer(
                    direction: .receiving,
                    headline: item.fileName,
                    pcName: pc.name,
                    progress: pct,
                    speedMbps: mbps,
                    completedCount: 0,
                    totalCount: 1,
                    detailText: item.formattedSize
                )
            }
            item.localURL = finalURL
            item.status = .saved
            completedPullIds.insert(item.id)
            pcOutboxStatus = "Received \(item.fileName)"
            UINotificationFeedbackGenerator().notificationOccurred(.success)
            liveActivity.updateTransfer(
                direction: .done,
                headline: "Received \(item.fileName)",
                pcName: pc.name,
                progress: 1.0,
                speedMbps: liveMbps,
                completedCount: 1,
                totalCount: 1,
                detailText: "Saved to FlashDrop",
                force: true
            )
            liveActivity.schedulePostTransferCleanup(pcName: pc.name, pinEnabled: pinToDynamicIsland)
            if autoSaveMediaToPhotos && item.isMediaFile {
                await saveToPhotoLibrary(item)
            }
        } catch {
            item.status = .failed(error.localizedDescription)
            liveActivity.updateTransfer(
                direction: .error,
                headline: "Receive failed",
                pcName: pc.name,
                progress: 0,
                speedMbps: 0,
                completedCount: 0,
                totalCount: 1,
                detailText: error.localizedDescription,
                force: true
            )
            liveActivity.schedulePostTransferCleanup(pcName: pc.name, pinEnabled: pinToDynamicIsland)
        }
    }

    func saveToPhotoLibrary(_ item: ReceivedItem) async {
        guard let url = item.localURL, item.isMediaFile, !item.savedToPhotos else { return }
        let auth = await PHPhotoLibrary.requestAuthorization(for: .addOnly)
        guard auth == .authorized || auth == .limited else {
            lastErrorMessage = "Enable Photos access in Settings to save media to Photos."
            return
        }
        do {
            try await PHPhotoLibrary.shared().performChanges {
                if item.isVideoFile {
                    PHAssetChangeRequest.creationRequestForAssetFromVideo(atFileURL: url)
                } else {
                    PHAssetChangeRequest.creationRequestForAssetFromImage(atFileURL: url)
                }
            }
            item.savedToPhotos = true
            UINotificationFeedbackGenerator().notificationOccurred(.success)
        } catch {
            lastErrorMessage = "Could not save \(item.fileName) to Photos: \(error.localizedDescription)"
        }
    }

    private func scheduleSendIfNeeded() {
        guard !isSendLoopScheduled else { return }
        isSendLoopScheduled = true

        Task {
            defer {
                self.isSendLoopScheduled = false
                self.isSending = false
                self.liveMbps = 0
            }

            try? await Task.sleep(nanoseconds: 80_000_000)

            while true {
                guard let pc = self.discovery.selectedPC else {
                    if self.sendQueue.contains(where: { $0.status == .queued }) {
                        self.lastErrorMessage = "No PC connected on Wi-Fi yet."
                    }
                    break
                }

                let batch = self.sendQueue.filter { $0.status == .queued }
                if batch.isEmpty { break }

                self.isSending = true
                let totalBytes = batch.reduce(UInt64(0)) { $0 + $1.fileSize }
                let headline = batch.count == 1 ? batch[0].fileName : "Sending \(batch.count) files"

                self.liveActivity.updateTransfer(
                    direction: .sending,
                    headline: headline,
                    pcName: pc.name,
                    progress: 0,
                    speedMbps: 0,
                    completedCount: 0,
                    totalCount: batch.count,
                    detailText: ByteCountFormatter.string(fromByteCount: Int64(totalBytes), countStyle: .file),
                    force: true
                )

                await FlashStreamClient.sendBatch(items: batch, to: pc) { [weak self] mbps in
                    guard let self else { return }
                    self.liveMbps = mbps
                    let sentBytes = batch.reduce(UInt64(0)) { $0 + $1.bytesSent }
                    let completed = batch.filter { $0.status.isFinished }.count
                    let activeName = batch.first(where: { $0.status.isActive })?.fileName ?? headline
                    let pct = totalBytes > 0 ? min(1.0, Double(sentBytes) / Double(totalBytes)) : 1.0

                    self.liveActivity.updateTransfer(
                        direction: .sending,
                        headline: activeName,
                        pcName: pc.name,
                        progress: pct,
                        speedMbps: mbps,
                        completedCount: completed,
                        totalCount: batch.count
                    )
                }

                let failedItems = batch.filter {
                    if case .failed = $0.status { return true }
                    return false
                }
                if failedItems.isEmpty {
                    UINotificationFeedbackGenerator().notificationOccurred(.success)
                    self.liveActivity.updateTransfer(
                        direction: .done,
                        headline: batch.count == 1 ? "Sent \(batch[0].fileName)" : "Sent \(batch.count) files",
                        pcName: pc.name,
                        progress: 1.0,
                        speedMbps: self.liveMbps,
                        completedCount: batch.count,
                        totalCount: batch.count,
                        detailText: "Saved on \(pc.name)",
                        force: true
                    )
                } else {
                    self.liveActivity.updateTransfer(
                        direction: .error,
                        headline: "Transfer failed",
                        pcName: pc.name,
                        progress: 0,
                        speedMbps: 0,
                        completedCount: batch.count - failedItems.count,
                        totalCount: batch.count,
                        detailText: "Check Wi-Fi connection to \(pc.name)",
                        force: true
                    )
                    let hadTimeoutOrRefused = failedItems.contains {
                        if case .failed(let msg) = $0.status {
                            return msg.localizedCaseInsensitiveContains("timed out")
                                || msg.localizedCaseInsensitiveContains("refused")
                        }
                        return false
                    }
                    if hadTimeoutOrRefused {
                        self.discovery.markUnreachable(pc)
                    }
                }
                self.liveActivity.schedulePostTransferCleanup(
                    pcName: self.discovery.selectedPC?.name ?? pc.name,
                    pinEnabled: self.pinToDynamicIsland
                )
            }
        }
    }

    private func startReceiveMonitor() {
        monitorTask?.cancel()
        monitorTask = Task {
            while !Task.isCancelled {
                await checkPCOutboxNow(manual: false)
                try? await Task.sleep(nanoseconds: 1_200_000_000)
            }
        }
    }
}
