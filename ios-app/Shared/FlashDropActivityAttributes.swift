import ActivityKit
import Foundation

enum FlashTransferDirection: String, Codable, Hashable {
    case ready
    case sending
    case receiving
    case done
    case error
}

struct FlashDropActivityAttributes: ActivityAttributes {
    public struct ContentState: Codable, Hashable {
        var direction: FlashTransferDirection
        var headline: String
        var pcName: String
        var progress: Double
        var speedMbps: Double
        var completedCount: Int
        var totalCount: Int
        var detailText: String
    }

    var sessionID: String
}
