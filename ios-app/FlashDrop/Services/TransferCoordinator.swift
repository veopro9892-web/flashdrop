import Foundation
import Photos
import SwiftUI

enum ReceiveStatus: Equatable {
    case available
    case downloading(progress: Double, mbps: Double)
    case saved
    case failed(String)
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

    @Published var sendQueue: [TransferItem] = []
    @Published var receivedItems: [ReceivedItem] = []

    @Published var isSending = false
    @Published var isReceiving = false
    @Published var liveMbps: Double = 0
    @Published var lastErrorMessage: String?

    @Published var autoSendOnPick = true
    @Published var autoReceiveFromPC = true
    @Published var autoSaveMediaToPhotos = false

    // Notch / Live Activity integration hooks (ready for ActivityKit extension)
    @Published var activeHeadline: String = ""
    @Published var activeOverallProgress: Double = 0

    private var monitorTask: Task<Void, Never>?
    private var activePullIds: Set<String> = []
    private var completedPullIds: Set<String> = []
    private var isSendLoopScheduled = false

    var receivedDirectory: URL {
        let docs = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask).first!
        return docs.appendingPathComponent("FlashDrop", isDirectory: true)
    }

    func start() {
        try? FileManager.default.createDirectory(at: receivedDirectory, withIntermediateDirectories: true)
        discovery.start()
        startReceiveMonitor()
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

    func checkPCOutboxNow() async {
        guard let pc = discovery.selectedPC else { return }
        do {
            let remoteList = try await FlashStreamClient.listOutgoing(on: pc)
            for remote in remoteList {
                guard !completedPullIds.contains(remote.id) else { continue }
                if !receivedItems.contains(where: { $0.id == remote.id }) {
                    let rec = ReceivedItem(remoteItem: remote)
                    receivedItems.insert(rec, at: 0)
                }
            }
            if autoReceiveFromPC {
                for rec in receivedItems where rec.status == .available {
                    await downloadFromPC(rec)
                }
            }
        } catch {
            // Transient poll misses while PC sleeps/offline are ignored silently
        }
    }

    func downloadFromPC(_ item: ReceivedItem) async {
        guard let pc = discovery.selectedPC else { return }
        guard !activePullIds.contains(item.id) else { return }
        activePullIds.insert(item.id)
        isReceiving = true
        activeHeadline = "Receiving \(item.fileName)"
        defer {
            activePullIds.remove(item.id)
            isReceiving = !activePullIds.isEmpty
            if !isReceiving && !isSending {
                liveMbps = 0
                activeHeadline = ""
            }
        }

        item.status = .downloading(progress: 0, mbps: 0)
        do {
            let finalURL = try await FlashStreamClient.pullOutgoingItem(
                item.remoteItem,
                from: pc,
                into: receivedDirectory
            ) { [weak self, weak item] receivedBytes, mbps in
                guard let item else { return }
                let pct = item.fileSize > 0 ? Double(receivedBytes) / Double(item.fileSize) : 1.0
                item.status = .downloading(progress: min(1.0, pct), mbps: mbps)
                self?.liveMbps = mbps
                self?.activeOverallProgress = min(1.0, pct)
            }
            item.localURL = finalURL
            item.status = .saved
            completedPullIds.insert(item.id)
            UINotificationFeedbackGenerator().notificationOccurred(.success)
            if autoSaveMediaToPhotos && item.isMediaFile {
                await saveToPhotoLibrary(item)
            }
        } catch {
            item.status = .failed(error.localizedDescription)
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
                self.activeHeadline = ""
                self.activeOverallProgress = 0
            }

            // Small batching window so multi-file PHPicker callbacks settle before dispatching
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
                self.activeHeadline = batch.count == 1 ? "Sending \(batch[0].fileName)" : "Sending \(batch.count) files"

                await FlashStreamClient.sendBatch(items: batch, to: pc) { [weak self] mbps in
                    guard let self else { return }
                    self.liveMbps = mbps
                    let total = batch.reduce(UInt64(0)) { $0 + $1.fileSize }
                    let sent = batch.reduce(UInt64(0)) { $0 + $1.bytesSent }
                    self.activeOverallProgress = total > 0 ? min(1.0, Double(sent) / Double(total)) : 1.0
                }
                UINotificationFeedbackGenerator().notificationOccurred(.success)
            }
        }
    }

    private func startReceiveMonitor() {
        monitorTask?.cancel()
        monitorTask = Task {
            while !Task.isCancelled {
                await checkPCOutboxNow()
                try? await Task.sleep(nanoseconds: 1_200_000_000)
            }
        }
    }
}
