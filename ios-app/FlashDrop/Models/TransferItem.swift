import Foundation
import SwiftUI

enum TransferStatus: Equatable {
    case queued
    case sending(progress: Double, mbps: Double)
    case sent(durationSeconds: Double, mbps: Double)
    case failed(String)

    var isFinished: Bool {
        if case .sent = self { return true }
        return false
    }

    var isActive: Bool {
        if case .sending = self { return true }
        return false
    }
}

@MainActor
final class TransferItem: ObservableObject, Identifiable {
    let id: UUID
    let fileName: String
    let fileSize: UInt64
    let fileURL: URL
    let isSecurityScoped: Bool
    let isTemporaryCopy: Bool

    @Published var status: TransferStatus = .queued
    @Published var bytesSent: UInt64 = 0

    init(
        id: UUID = UUID(),
        fileName: String,
        fileSize: UInt64,
        fileURL: URL,
        isSecurityScoped: Bool = false,
        isTemporaryCopy: Bool = false
    ) {
        self.id = id
        self.fileName = fileName
        self.fileSize = fileSize
        self.fileURL = fileURL
        self.isSecurityScoped = isSecurityScoped
        self.isTemporaryCopy = isTemporaryCopy
    }

    func releaseAccess() {
        if isSecurityScoped {
            fileURL.stopAccessingSecurityScopedResource()
        }
        if isTemporaryCopy {
            try? FileManager.default.removeItem(at: fileURL)
        }
    }

    var formattedSize: String {
        ByteCountFormatter.string(fromByteCount: Int64(fileSize), countStyle: .file)
    }
}
