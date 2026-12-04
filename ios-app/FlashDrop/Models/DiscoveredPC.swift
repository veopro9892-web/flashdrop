import Foundation

enum DiscoverySource: String, Codable, Hashable {
    case bonjour = "Wi-Fi Auto"
    case saved = "Saved PC"
    case lanScan = "LAN Scan"
    case manual = "Paired"
}

struct DiscoveredPC: Identifiable, Hashable, Codable {
    var id: String { "\(host):\(tcpPort)" }
    let name: String
    let host: String
    let tcpPort: UInt16
    let httpPort: UInt16
    let source: DiscoverySource

    enum CodingKeys: String, CodingKey {
        case name, host, tcpPort, httpPort, source
    }
}
