import Darwin
import Foundation
import Network

@MainActor
final class DiscoveryManager: ObservableObject {
    @Published var discoveredPCs: [DiscoveredPC] = []
    @Published var selectedPC: DiscoveredPC?
    @Published var isScanning = false
    @Published var statusNote = "Searching Wi-Fi for your PC..."

    private var browser: NWBrowser?
    private let browserQueue = DispatchQueue(label: "com.flashdrop.bonjour", qos: .userInitiated)
    private let savedPCKey = "flashdrop.savedPC.v1"

    func start() {
        refresh()
    }

    func refresh() {
        verifyCurrentAndSavedPCs()
        browser?.cancel()
        startBonjourBrowser()
        Task {
            await scanLANSubnet()
        }
    }

    func select(_ pc: DiscoveredPC) {
        selectedPC = pc
        if !discoveredPCs.contains(where: { $0.id == pc.id }) {
            discoveredPCs.insert(pc, at: 0)
        } else {
            discoveredPCs = discoveredPCs.map { $0.id == pc.id ? pc : $0 }
        }
        if let encoded = try? JSONEncoder().encode(pc) {
            UserDefaults.standard.set(encoded, forKey: savedPCKey)
        }
        statusNote = "Connected to \(pc.name)"
    }

    func markUnreachable(_ pc: DiscoveredPC) {
        discoveredPCs.removeAll { $0.id == pc.id }
        if selectedPC?.id == pc.id {
            selectedPC = discoveredPCs.first
            if let fallback = selectedPC {
                statusNote = "Switched to \(fallback.name) (\(fallback.host))"
            } else {
                statusNote = "\(pc.host) unreachable — scanning Wi-Fi..."
                refresh()
            }
        }
    }

    func pairFromScannedString(_ raw: String) async -> Bool {
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        var host: String?
        var tcpPort: UInt16 = 47891

        if let url = URL(string: trimmed), let urlHost = url.host {
            host = urlHost
            if let comps = URLComponents(url: url, resolvingAgainstBaseURL: false),
               let tcpVal = comps.queryItems?.first(where: { $0.name == "tcp" })?.value,
               let parsed = UInt16(tcpVal) {
                tcpPort = parsed
            } else if url.scheme == "flashdrop", let port = url.port {
                tcpPort = UInt16(port)
            }
        } else {
            let parts = trimmed.split(separator: ":")
            if let first = parts.first {
                host = String(first)
            }
            if parts.count == 2, let parsed = UInt16(parts[1]) {
                tcpPort = parsed
            }
        }

        guard let targetHost = host, !targetHost.isEmpty else {
            statusNote = "Invalid QR or address"
            return false
        }

        statusNote = "Connecting to \(targetHost)..."
        do {
            let pc = try await FlashStreamClient.ping(host: targetHost, port: tcpPort, source: .manual, timeout: 2.0)
            select(pc)
            return true
        } catch {
            statusNote = "Could not reach \(targetHost):\(tcpPort)"
            return false
        }
    }

    private func verifyCurrentAndSavedPCs() {
        var candidatesToCheck: [DiscoveredPC] = discoveredPCs
        if let current = selectedPC, !candidatesToCheck.contains(where: { $0.id == current.id }) {
            candidatesToCheck.insert(current, at: 0)
        }
        if let data = UserDefaults.standard.data(forKey: savedPCKey),
           let saved = try? JSONDecoder().decode(DiscoveredPC.self, from: data),
           !candidatesToCheck.contains(where: { $0.id == saved.id }) {
            candidatesToCheck.append(saved)
        }

        for candidate in candidatesToCheck {
            Task {
                do {
                    let live = try await FlashStreamClient.ping(
                        host: candidate.host,
                        port: candidate.tcpPort,
                        source: candidate.source == .saved ? .saved : candidate.source,
                        timeout: 0.8
                    )
                    self.registerDiscovered(live)
                } catch {
                    self.discoveredPCs.removeAll { $0.id == candidate.id }
                    if self.selectedPC?.id == candidate.id {
                        self.selectedPC = self.discoveredPCs.first
                        if self.selectedPC == nil {
                            self.statusNote = "Saved IP unreachable — scanning Wi-Fi..."
                        }
                    }
                }
            }
        }
    }

    private func startBonjourBrowser() {
        let descriptor = NWBrowser.Descriptor.bonjour(type: "_flashdrop._tcp", domain: "local.")
        let params = NWParameters()
        params.includePeerToPeer = true
        let nwBrowser = NWBrowser(for: descriptor, using: params)
        self.browser = nwBrowser

        nwBrowser.browseResultsChangedHandler = { [weak self] results, _ in
            guard let self else { return }
            for result in results {
                Task {
                    if let pc = try? await FlashStreamClient.resolveAndPing(
                        endpoint: result.endpoint,
                        source: .bonjour,
                        timeout: 2.0
                    ) {
                        await MainActor.run {
                            self.registerDiscovered(pc)
                        }
                    }
                }
            }
        }
        nwBrowser.start(queue: browserQueue)
    }

    private func scanLANSubnet() async {
        guard !isScanning else { return }
        isScanning = true
        defer { isScanning = false }

        guard let localIP = Self.wifiIPv4Address() else {
            if selectedPC == nil {
                statusNote = "Connect iPhone & PC to the same Wi-Fi"
            }
            return
        }

        let octets = localIP.split(separator: ".")
        guard octets.count == 4 else { return }
        let prefix = "\(octets[0]).\(octets[1]).\(octets[2])"
        let selfLast = Int(octets[3]) ?? -1

        let candidates = (1...254).filter { $0 != selfLast }.map { "\(prefix).\($0)" }

        for batchStart in stride(from: 0, to: candidates.count, by: 32) {
            let batchEnd = min(batchStart + 32, candidates.count)
            let slice = Array(candidates[batchStart..<batchEnd])
            await withTaskGroup(of: DiscoveredPC?.self) { group in
                for ip in slice {
                    group.addTask {
                        try? await FlashStreamClient.ping(
                            host: ip,
                            port: 47891,
                            source: .lanScan,
                            timeout: 0.35
                        )
                    }
                }
                for await found in group {
                    if let pc = found {
                        registerDiscovered(pc)
                    }
                }
            }
        }

        if selectedPC == nil {
            statusNote = "No PC found on \(prefix).x. Check PC receiver or scan QR."
        }
    }

    private func registerDiscovered(_ pc: DiscoveredPC) {
        if !discoveredPCs.contains(where: { $0.id == pc.id }) {
            discoveredPCs.append(pc)
        } else {
            discoveredPCs = discoveredPCs.map { $0.id == pc.id ? pc : $0 }
        }
        if selectedPC == nil || selectedPC?.id == pc.id {
            select(pc)
        }
    }

    private static func wifiIPv4Address() -> String? {
        var ifaddr: UnsafeMutablePointer<ifaddrs>?
        guard getifaddrs(&ifaddr) == 0, let firstAddr = ifaddr else { return nil }
        defer { freeifaddrs(ifaddr) }

        var ptr: UnsafeMutablePointer<ifaddrs>? = firstAddr
        while let current = ptr {
            defer { ptr = current.pointee.ifa_next }
            let interface = current.pointee
            guard let addr = interface.ifa_addr, addr.pointee.sa_family == UInt8(AF_INET) else {
                continue
            }
            let name = String(cString: interface.ifa_name)
            guard name.hasPrefix("en") else { continue }

            var hostname = [CChar](repeating: 0, count: Int(NI_MAXHOST))
            let len = socklen_t(addr.pointee.sa_len)
            if getnameinfo(addr, len, &hostname, socklen_t(hostname.count), nil, 0, NI_NUMERICHOST) == 0 {
                let ip = String(cString: hostname)
                if !ip.hasPrefix("127.") && !ip.hasPrefix("169.254.") {
                    return ip
                }
            }
        }
        return nil
    }
}
