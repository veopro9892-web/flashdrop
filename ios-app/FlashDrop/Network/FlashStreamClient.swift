import Foundation
import Network
import UIKit

enum FlashStreamError: LocalizedError {
    case invalidEndpoint
    case connectionTimeout
    case connectionFailed(String)
    case protocolMismatch
    case serverError(String)
    case fileOpenFailed(String)

    var errorDescription: String? {
        switch self {
        case .invalidEndpoint:
            return "Invalid PC IP address or port."
        case .connectionTimeout:
            return "Connection timed out."
        case .connectionFailed(let msg):
            return "Connection failed: \(msg)"
        case .protocolMismatch:
            return "Unexpected response from PC receiver."
        case .serverError(let msg):
            return msg
        case .fileOpenFailed(let name):
            return "Could not read file \(name)."
        }
    }
}

final class FlashConnection {
    private let connection: NWConnection
    private let queue: DispatchQueue
    private var readBuffer = Data()
    private var isClosed = false

    init(host: String, port: UInt16) throws {
        guard let nwPort = NWEndpoint.Port(rawValue: port) else {
            throw FlashStreamError.invalidEndpoint
        }
        let tcpOpts = NWProtocolTCP.Options()
        tcpOpts.noDelay = true
        let params = NWParameters(tls: nil, tcp: tcpOpts)
        self.connection = NWConnection(host: NWEndpoint.Host(host), port: nwPort, using: params)
        self.queue = DispatchQueue(label: "com.flashdrop.tcp.\(UUID().uuidString)", qos: .userInitiated)
    }

    init(endpoint: NWEndpoint) {
        let tcpOpts = NWProtocolTCP.Options()
        tcpOpts.noDelay = true
        let params = NWParameters(tls: nil, tcp: tcpOpts)
        self.connection = NWConnection(to: endpoint, using: params)
        self.queue = DispatchQueue(label: "com.flashdrop.tcp.\(UUID().uuidString)", qos: .userInitiated)
    }

    func connect(timeoutSeconds: TimeInterval = 4.0) async throws {
        try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, Error>) in
            let guardBox = ResumeOnceBox()

            let timeoutWork = DispatchWorkItem {
                guardBox.tryResume {
                    self.connection.cancel()
                    cont.resume(throwing: FlashStreamError.connectionTimeout)
                }
            }
            queue.asyncAfter(deadline: .now() + timeoutSeconds, execute: timeoutWork)

            connection.stateUpdateHandler = { state in
                switch state {
                case .ready:
                    timeoutWork.cancel()
                    guardBox.tryResume {
                        cont.resume()
                    }
                case .failed(let error):
                    timeoutWork.cancel()
                    guardBox.tryResume {
                        self.connection.cancel()
                        cont.resume(throwing: FlashStreamError.connectionFailed(error.localizedDescription))
                    }
                case .cancelled:
                    timeoutWork.cancel()
                    guardBox.tryResume {
                        cont.resume(throwing: FlashStreamError.connectionFailed("Cancelled"))
                    }
                case .waiting(let error):
                    // Local LAN endpoints that reject immediately enter .waiting on iOS when port closed
                    if case .posix(let code) = error, code == .ECONNREFUSED {
                        timeoutWork.cancel()
                        guardBox.tryResume {
                            self.connection.cancel()
                            cont.resume(throwing: FlashStreamError.connectionFailed("Connection refused"))
                        }
                    }
                default:
                    break
                }
            }

            connection.start(queue: queue)
        }
    }

    var remoteIPv4: String? {
        guard case let .hostPort(host, _) = connection.currentPath?.remoteEndpoint else {
            return nil
        }
        switch host {
        case .ipv4(let addr):
            // Strip zone suffix if any
            let raw = "\(addr)"
            return raw.split(separator: "%").first.map(String.init)
        default:
            return nil
        }
    }

    func sendAll(_ data: Data) async throws {
        try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, Error>) in
            connection.send(content: data, completion: .contentProcessed { error in
                if let error {
                    cont.resume(throwing: FlashStreamError.connectionFailed(error.localizedDescription))
                } else {
                    cont.resume()
                }
            })
        }
    }

    func readExact(_ count: Int) async throws -> Data {
        while readBuffer.count < count {
            if isClosed {
                throw FlashStreamError.connectionFailed("Connection closed by PC")
            }
            let chunk: Data = try await withCheckedThrowingContinuation { cont in
                connection.receive(minimumIncompleteLength: 1, maximumLength: 65536) { data, _, isComplete, error in
                    if let error {
                        cont.resume(throwing: FlashStreamError.connectionFailed(error.localizedDescription))
                        return
                    }
                    if let data, !data.isEmpty {
                        cont.resume(returning: data)
                    } else if isComplete {
                        cont.resume(returning: Data())
                    } else {
                        cont.resume(throwing: FlashStreamError.connectionFailed("Unexpected empty read"))
                    }
                }
            }
            if chunk.isEmpty {
                isClosed = true
                if readBuffer.count < count {
                    throw FlashStreamError.connectionFailed("Unexpected EOF")
                }
            } else {
                readBuffer.append(chunk)
            }
        }
        let result = Data(readBuffer.prefix(count))
        readBuffer.removeFirst(count)
        return result
    }

    func close() {
        connection.stateUpdateHandler = nil
        connection.cancel()
    }
}

final class FlashStreamClient {
    static let magic: [UInt8] = [0x46, 0x4C, 0x53, 0x48] // "FLSH"
    static let protoVersion: UInt8 = 1
    static let opPing: UInt8 = 0x01
    static let opStreamFile: UInt8 = 0x03
    static let opPrepareChunked: UInt8 = 0x04
    static let opUploadChunk: UInt8 = 0x05
    static let opListOutgoing: UInt8 = 0x06
    static let opPullFile: UInt8 = 0x07
    static let opAckOutgoing: UInt8 = 0x08

    static let chunkedThresholdBytes: UInt64 = 16 * 1024 * 1024
    static let chunkSizeBytes: Int = 4 * 1024 * 1024
    static let streamSliceBytes: Int = 1024 * 1024
    static let maxParallelLanes: Int = 4

    static func ping(host: String, port: UInt16 = 47891, source: DiscoverySource, timeout: TimeInterval = 0.6) async throws -> DiscoveredPC {
        let conn = try FlashConnection(host: host, port: port)
        defer { conn.close() }
        try await conn.connect(timeoutSeconds: timeout)
        return try await performPing(over: conn, fallbackHost: host, source: source)
    }

    static func resolveAndPing(endpoint: NWEndpoint, source: DiscoverySource, timeout: TimeInterval = 2.0) async throws -> DiscoveredPC {
        let conn = FlashConnection(endpoint: endpoint)
        defer { conn.close() }
        try await conn.connect(timeoutSeconds: timeout)
        guard let ip = conn.remoteIPv4 else {
            throw FlashStreamError.invalidEndpoint
        }
        return try await performPing(over: conn, fallbackHost: ip, source: source)
    }

    private static func performPing(over conn: FlashConnection, fallbackHost: String, source: DiscoverySource) async throws -> DiscoveredPC {
        var req = Data(magic)
        req.append(protoVersion)
        req.append(opPing)
        try await conn.sendAll(req)

        let head = try await conn.readExact(7)
        guard Array(head.prefix(4)) == magic, head[4] == protoVersion else {
            throw FlashStreamError.protocolMismatch
        }
        let nameLen = Int(readUInt16BE(head, at: 5))
        let rest = try await conn.readExact(nameLen + 4)
        let pcName = String(data: rest.prefix(nameLen), encoding: .utf8) ?? "FlashDrop PC"
        let httpPort = readUInt16BE(rest, at: nameLen)
        let tcpPort = readUInt16BE(rest, at: nameLen + 2)
        return DiscoveredPC(
            name: pcName,
            host: fallbackHost,
            tcpPort: tcpPort,
            httpPort: httpPort,
            source: source
        )
    }

    struct RemoteOutgoingItem: Identifiable, Hashable {
        let idData: Data
        var id: String { idData.map { String(format: "%02x", $0) }.joined() }
        let fileName: String
        let fileSize: UInt64
    }

    static func listOutgoing(on pc: DiscoveredPC) async throws -> [RemoteOutgoingItem] {
        let conn = try FlashConnection(host: pc.host, port: pc.tcpPort)
        defer { conn.close() }
        try await conn.connect(timeoutSeconds: 2.0)

        var req = Data(magic)
        req.append(protoVersion)
        req.append(opListOutgoing)
        try await conn.sendAll(req)

        let head = try await conn.readExact(3)
        guard head[0] == 0x00 else {
            throw FlashStreamError.protocolMismatch
        }
        let count = Int(readUInt16BE(head, at: 1))
        var results: [RemoteOutgoingItem] = []
        results.reserveCapacity(count)

        for _ in 0..<count {
            let itemId = try await conn.readExact(16)
            let nLenBytes = try await conn.readExact(2)
            let nameLen = Int(readUInt16BE(nLenBytes, at: 0))
            let nameData = try await conn.readExact(nameLen)
            let sizeData = try await conn.readExact(8)
            let name = String(data: nameData, encoding: .utf8) ?? "file.bin"
            let size = readUInt64BE(sizeData, at: 0)
            results.append(RemoteOutgoingItem(idData: itemId, fileName: name, fileSize: size))
        }
        return results
    }

    static func pullOutgoingItem(
        _ item: RemoteOutgoingItem,
        from pc: DiscoveredPC,
        into directory: URL,
        onProgress: @escaping @MainActor (UInt64, Double) -> Void
    ) async throws -> URL {
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let safeBase = URL(fileURLWithPath: item.fileName).lastPathComponent
        let cleanName = safeBase.isEmpty ? "file.bin" : safeBase
        let tempURL = directory.appendingPathComponent(".flashdrop_dl_\(UUID().uuidString)_\(cleanName)")

        let conn = try FlashConnection(host: pc.host, port: pc.tcpPort)
        defer { conn.close() }
        try await conn.connect(timeoutSeconds: 5.0)

        var req = Data(capacity: 38)
        req.append(contentsOf: magic)
        req.append(protoVersion)
        req.append(opPullFile)
        req.append(item.idData)
        appendUInt64BE(&req, 0) // offset 0
        appendUInt64BE(&req, 0) // entire file
        try await conn.sendAll(req)

        let status = try await conn.readExact(1)
        if status[0] != 0x00 {
            let lenBytes = try await conn.readExact(2)
            let errLen = Int(readUInt16BE(lenBytes, at: 0))
            let errData = try await conn.readExact(errLen)
            throw FlashStreamError.serverError(String(data: errData, encoding: .utf8) ?? "Pull failed")
        }

        let lenData = try await conn.readExact(8)
        let expectedBytes = readUInt64BE(lenData, at: 0)

        FileManager.default.createFile(atPath: tempURL.path, contents: nil)
        let handle = try FileHandle(forWritingTo: tempURL)
        var closeSucceeded = false
        defer {
            try? handle.close()
            if !closeSucceeded {
                try? FileManager.default.removeItem(at: tempURL)
            }
        }

        let startedAt = Date()
        var received: UInt64 = 0
        var lastReport = Date.distantPast
        while received < expectedBytes {
            let remaining = Int(min(UInt64(512 * 1024), expectedBytes - received))
            let chunk = try await conn.readExact(remaining)
            try handle.write(contentsOf: chunk)
            received += UInt64(chunk.count)
            let now = Date()
            if received >= expectedBytes || now.timeIntervalSince(lastReport) >= 0.08 {
                lastReport = now
                let elapsed = max(0.01, now.timeIntervalSince(startedAt))
                let mbps = (Double(received) / (1024.0 * 1024.0)) / elapsed
                await onProgress(received, mbps)
            }
        }
        try handle.close()

        let finalURL = uniqueFileURL(in: directory, preferredName: cleanName)
        try FileManager.default.moveItem(at: tempURL, to: finalURL)
        closeSucceeded = true

        // Acknowledge completion back to PC so it clears outbox
        var ackReq = Data(capacity: 22)
        ackReq.append(contentsOf: magic)
        ackReq.append(protoVersion)
        ackReq.append(opAckOutgoing)
        ackReq.append(item.idData)
        try await conn.sendAll(ackReq)
        _ = try? await conn.readExact(1)

        return finalURL
    }

    private static func uniqueFileURL(in directory: URL, preferredName: String) -> URL {
        let initial = directory.appendingPathComponent(preferredName)
        if !FileManager.default.fileExists(atPath: initial.path) {
            return initial
        }
        let ext = (preferredName as NSString).pathExtension
        let stem = (preferredName as NSString).deletingPathExtension
        for idx in 1...10000 {
            let candidateName = ext.isEmpty ? "\(stem) (\(idx))" : "\(stem) (\(idx)).\(ext)"
            let candidate = directory.appendingPathComponent(candidateName)
            if !FileManager.default.fileExists(atPath: candidate.path) {
                return candidate
            }
        }
        return directory.appendingPathComponent("\(UUID().uuidString)_\(preferredName)")
    }

    @MainActor
    static func sendBatch(
        items: [TransferItem],
        to pc: DiscoveredPC,
        onAggregateSpeed: @escaping @MainActor (Double) -> Void
    ) async {
        let pending = items.filter {
            switch $0.status {
            case .queued, .failed: return true
            default: return false
            }
        }
        guard !pending.isEmpty else { return }

        UIApplication.shared.isIdleTimerDisabled = true
        let bgTask = UIApplication.shared.beginBackgroundTask(withName: "FlashDropTransfer") {}
        defer {
            UIApplication.shared.isIdleTimerDisabled = false
            onAggregateSpeed(0)
            if bgTask != .invalid {
                UIApplication.shared.endBackgroundTask(bgTask)
            }
        }

        let speedTracker = SpeedTracker()
        let tickerTask = Task {
            while !Task.isCancelled {
                try? await Task.sleep(nanoseconds: 120_000_000)
                await MainActor.run {
                    onAggregateSpeed(speedTracker.currentMbps())
                }
            }
        }
        defer { tickerTask.cancel() }

        let standardItems = pending.filter { $0.fileSize < chunkedThresholdBytes }
        let largeItems = pending.filter { $0.fileSize >= chunkedThresholdBytes }

        // 1. Blast all standard photos, PDFs, docs, and clips concurrently across 4 persistent TCP lanes
        if !standardItems.isEmpty {
            let queueBox = QueueBox(items: standardItems)
            let workerCount = min(maxParallelLanes, standardItems.count)
            await withTaskGroup(of: Void.self) { group in
                for _ in 0..<workerCount {
                    group.addTask {
                        var persistentConn: FlashConnection?
                        defer { persistentConn?.close() }

                        while let item = queueBox.next() {
                            do {
                                if persistentConn == nil {
                                    let c = try FlashConnection(host: pc.host, port: pc.tcpPort)
                                    try await c.connect(timeoutSeconds: 5.0)
                                    persistentConn = c
                                }
                                try await sendWholeFile(
                                    item: item,
                                    over: persistentConn!,
                                    speedTracker: speedTracker
                                )
                            } catch {
                                persistentConn?.close()
                                persistentConn = nil
                                await MainActor.run {
                                    item.status = .failed(error.localizedDescription)
                                }
                            }
                        }
                    }
                }
            }
        }

        // 2. Stripe each large video / archive across 4 parallel TCP connections in 4 MB chunks
        for item in largeItems {
            do {
                try await sendChunkedParallel(item: item, to: pc, speedTracker: speedTracker)
            } catch {
                await MainActor.run {
                    item.status = .failed(error.localizedDescription)
                }
            }
        }
    }

    private static func sendWholeFile(
        item: TransferItem,
        over conn: FlashConnection,
        speedTracker: SpeedTracker
    ) async throws {
        let (id, fileName, fileSize, fileURL) = await MainActor.run {
            (item.id, item.fileName, item.fileSize, item.fileURL)
        }
        let handle: FileHandle
        do {
            handle = try FileHandle(forReadingFrom: fileURL)
        } catch {
            throw FlashStreamError.fileOpenFailed(fileName)
        }
        defer { try? handle.close() }

        let startedAt = Date()
        await MainActor.run {
            item.bytesSent = 0
            item.status = .sending(progress: 0, mbps: 0)
        }

        let nameData = Data(fileName.utf8)
        var header = Data(capacity: 32 + nameData.count)
        header.append(contentsOf: magic)
        header.append(protoVersion)
        header.append(opStreamFile)
        header.append(uuidData(id))
        appendUInt16BE(&header, UInt16(min(nameData.count, 4096)))
        header.append(nameData.prefix(4096))
        appendUInt64BE(&header, fileSize)

        try await conn.sendAll(header)

        var totalSent: UInt64 = 0
        var lastUiUpdate = Date()
        while true {
            let chunk: Data = autoreleasepool {
                (try? handle.read(upToCount: streamSliceBytes)) ?? Data()
            }
            if chunk.isEmpty { break }
            try await conn.sendAll(chunk)
            let count = UInt64(chunk.count)
            totalSent += count
            speedTracker.add(bytes: count)

            let now = Date()
            if now.timeIntervalSince(lastUiUpdate) >= 0.08 {
                lastUiUpdate = now
                let elapsed = max(0.01, now.timeIntervalSince(startedAt))
                let pct = fileSize > 0 ? Double(totalSent) / Double(fileSize) : 1.0
                let mbps = (Double(totalSent) / (1024.0 * 1024.0)) / elapsed
                await MainActor.run {
                    item.bytesSent = totalSent
                    item.status = .sending(progress: min(1.0, pct), mbps: mbps)
                }
            }
        }

        let ack = try await conn.readExact(1)
        if ack[0] == 0x00 {
            let lenBytes = try await conn.readExact(2)
            let savedLen = Int(readUInt16BE(lenBytes, at: 0))
            _ = try await conn.readExact(savedLen)
        } else {
            let lenBytes = try await conn.readExact(2)
            let errLen = Int(readUInt16BE(lenBytes, at: 0))
            let errData = try await conn.readExact(errLen)
            let msg = String(data: errData, encoding: .utf8) ?? "Server rejected file"
            throw FlashStreamError.serverError(msg)
        }

        let totalElapsed = max(0.001, Date().timeIntervalSince(startedAt))
        let avgMbps = (Double(fileSize) / (1024.0 * 1024.0)) / totalElapsed
        await MainActor.run {
            item.bytesSent = fileSize
            item.status = .sent(durationSeconds: totalElapsed, mbps: avgMbps)
            item.releaseAccess()
        }
    }

    private static func sendChunkedParallel(
        item: TransferItem,
        to pc: DiscoveredPC,
        speedTracker: SpeedTracker
    ) async throws {
        let (id, fileName, fileSize, fileURL) = await MainActor.run {
            (item.id, item.fileName, item.fileSize, item.fileURL)
        }

        let chunkSize = UInt64(chunkSizeBytes)
        let totalChunks = UInt32((fileSize + chunkSize - 1) / chunkSize)
        let startedAt = Date()

        await MainActor.run {
            item.bytesSent = 0
            item.status = .sending(progress: 0, mbps: 0)
        }

        // 1. Prepare pre-allocated temp file on Windows PC
        do {
            let ctrl = try FlashConnection(host: pc.host, port: pc.tcpPort)
            defer { ctrl.close() }
            try await ctrl.connect(timeoutSeconds: 5.0)

            let nameData = Data(fileName.utf8)
            var prep = Data(capacity: 36 + nameData.count)
            prep.append(contentsOf: magic)
            prep.append(protoVersion)
            prep.append(opPrepareChunked)
            prep.append(uuidData(id))
            appendUInt16BE(&prep, UInt16(min(nameData.count, 4096)))
            prep.append(nameData.prefix(4096))
            appendUInt64BE(&prep, fileSize)
            appendUInt32BE(&prep, totalChunks)

            try await ctrl.sendAll(prep)
            let ack = try await ctrl.readExact(1)
            if ack[0] != 0x00 {
                let lenBytes = try await ctrl.readExact(2)
                let errLen = Int(readUInt16BE(lenBytes, at: 0))
                let errData = try await ctrl.readExact(errLen)
                throw FlashStreamError.serverError(String(data: errData, encoding: .utf8) ?? "Prepare failed")
            }
        }

        // 2. Stripe chunks concurrently across 4 TCP connections
        let nextIndex = ChunkCounter(total: totalChunks)
        let progressBox = ProgressCounter(totalBytes: fileSize)
        let laneCount = min(maxParallelLanes, Int(totalChunks))

        try await withThrowingTaskGroup(of: Void.self) { group in
            for _ in 0..<laneCount {
                group.addTask {
                    let conn = try FlashConnection(host: pc.host, port: pc.tcpPort)
                    defer { conn.close() }
                    try await conn.connect(timeoutSeconds: 5.0)

                    let handle = try FileHandle(forReadingFrom: fileURL)
                    defer { try? handle.close() }

                    while let chunkIdx = nextIndex.next() {
                        let offset = UInt64(chunkIdx) * chunkSize
                        let thisChunkLen = UInt32(min(chunkSize, fileSize - offset))

                        var hdr = Data(capacity: 38)
                        hdr.append(contentsOf: magic)
                        hdr.append(protoVersion)
                        hdr.append(opUploadChunk)
                        hdr.append(uuidData(id))
                        appendUInt32BE(&hdr, chunkIdx)
                        appendUInt64BE(&hdr, offset)
                        appendUInt32BE(&hdr, thisChunkLen)
                        try await conn.sendAll(hdr)

                        try handle.seek(toOffset: offset)
                        var remaining = Int(thisChunkLen)
                        while remaining > 0 {
                            let sliceLen = min(remaining, 512 * 1024)
                            let slice: Data = autoreleasepool {
                                (try? handle.read(upToCount: sliceLen)) ?? Data()
                            }
                            if slice.isEmpty {
                                throw FlashStreamError.fileOpenFailed(fileName)
                            }
                            try await conn.sendAll(slice)
                            let sentCount = UInt64(slice.count)
                            remaining -= slice.count
                            speedTracker.add(bytes: sentCount)
                            if let snapshot = progressBox.addAndMaybeReport(sentCount) {
                                let elapsed = max(0.01, Date().timeIntervalSince(startedAt))
                                let pct = Double(snapshot) / Double(fileSize)
                                let mbps = (Double(snapshot) / (1024.0 * 1024.0)) / elapsed
                                await MainActor.run {
                                    item.bytesSent = snapshot
                                    item.status = .sending(progress: min(1.0, pct), mbps: mbps)
                                }
                            }
                        }

                        let ack = try await conn.readExact(1)
                        if ack[0] == 0x00 {
                            _ = try await conn.readExact(1) // is_finished byte
                        } else {
                            let lenBytes = try await conn.readExact(2)
                            let errLen = Int(readUInt16BE(lenBytes, at: 0))
                            let errData = try await conn.readExact(errLen)
                            throw FlashStreamError.serverError(String(data: errData, encoding: .utf8) ?? "Chunk rejected")
                        }
                    }
                }
            }
            try await group.waitForAll()
        }

        let totalElapsed = max(0.001, Date().timeIntervalSince(startedAt))
        let avgMbps = (Double(fileSize) / (1024.0 * 1024.0)) / totalElapsed
        await MainActor.run {
            item.bytesSent = fileSize
            item.status = .sent(durationSeconds: totalElapsed, mbps: avgMbps)
            item.releaseAccess()
        }
    }
}

private final class ResumeOnceBox: @unchecked Sendable {
    private let lock = NSLock()
    private var done = false

    func tryResume(_ body: () -> Void) {
        lock.lock()
        let shouldRun = !done
        if shouldRun { done = true }
        lock.unlock()
        if shouldRun {
            body()
        }
    }
}

private final class QueueBox<T>: @unchecked Sendable {
    private let lock = NSLock()
    private var items: [T]
    private var idx = 0

    init(items: [T]) {
        self.items = items
    }

    func next() -> T? {
        lock.lock()
        defer { lock.unlock() }
        guard idx < items.count else { return nil }
        let val = items[idx]
        idx += 1
        return val
    }
}

private final class ChunkCounter: @unchecked Sendable {
    private let lock = NSLock()
    private var current: UInt32 = 0
    private let total: UInt32

    init(total: UInt32) {
        self.total = total
    }

    func next() -> UInt32? {
        lock.lock()
        defer { lock.unlock() }
        guard current < total else { return nil }
        let val = current
        current += 1
        return val
    }
}

private final class ProgressCounter: @unchecked Sendable {
    private let lock = NSLock()
    private var sent: UInt64 = 0
    private let totalBytes: UInt64
    private var lastReport = Date.distantPast

    init(totalBytes: UInt64) {
        self.totalBytes = totalBytes
    }

    func addAndMaybeReport(_ bytes: UInt64) -> UInt64? {
        lock.lock()
        defer { lock.unlock() }
        sent += bytes
        let now = Date()
        if sent >= totalBytes || now.timeIntervalSince(lastReport) >= 0.08 {
            lastReport = now
            return sent
        }
        return nil
    }
}

private final class SpeedTracker: @unchecked Sendable {
    private let lock = NSLock()
    private var samples: [(Date, UInt64)] = []

    func add(bytes: UInt64) {
        let now = Date()
        lock.lock()
        samples.append((now, bytes))
        prune(now: now)
        lock.unlock()
    }

    func currentMbps() -> Double {
        let now = Date()
        lock.lock()
        prune(now: now)
        let sum = samples.reduce(UInt64(0)) { $0 + $1.1 }
        let first = samples.first?.0 ?? now
        lock.unlock()
        if sum == 0 { return 0 }
        let span = max(0.25, now.timeIntervalSince(first))
        return (Double(sum) / (1024.0 * 1024.0)) / span
    }

    private func prune(now: Date) {
        let cutoff = now.addingTimeInterval(-1.5)
        while let first = samples.first, first.0 < cutoff {
            samples.removeFirst()
        }
    }
}

private func uuidData(_ id: UUID) -> Data {
    withUnsafeBytes(of: id.uuid) { Data($0) }
}

private func appendUInt16BE(_ data: inout Data, _ val: UInt16) {
    withUnsafeBytes(of: val.bigEndian) { data.append(contentsOf: $0) }
}

private func appendUInt32BE(_ data: inout Data, _ val: UInt32) {
    withUnsafeBytes(of: val.bigEndian) { data.append(contentsOf: $0) }
}

private func appendUInt64BE(_ data: inout Data, _ val: UInt64) {
    withUnsafeBytes(of: val.bigEndian) { data.append(contentsOf: $0) }
}

private func readUInt16BE(_ data: Data, at offset: Int) -> UInt16 {
    let i = data.startIndex + offset
    return (UInt16(data[i]) << 8) | UInt16(data[i + 1])
}

private func readUInt64BE(_ data: Data, at offset: Int) -> UInt64 {
    let i = data.startIndex + offset
    var value: UInt64 = 0
    for shift in 0..<8 {
        value = (value << 8) | UInt64(data[i + shift])
    }
    return value
}
