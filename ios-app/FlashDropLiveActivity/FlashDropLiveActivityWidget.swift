import ActivityKit
import SwiftUI
import WidgetKit

struct FlashDropLiveActivityWidget: Widget {
    var body: some WidgetConfiguration {
        ActivityConfiguration(for: FlashDropActivityAttributes.self) { context in
            LockScreenBannerView(state: context.state)
                .widgetURL(URL(string: "flashdrop://open"))
        } dynamicIsland: { context in
            DynamicIsland {
                DynamicIslandExpandedRegion(.leading) {
                    HStack(spacing: 6) {
                        Image(systemName: iconName(for: context.state.direction))
                            .font(.headline)
                            .foregroundStyle(accentColor(for: context.state.direction))
                        VStack(alignment: .leading, spacing: 1) {
                            Text("FlashDrop")
                                .font(.caption.weight(.bold))
                                .foregroundStyle(.white)
                            Text(context.state.pcName)
                                .font(.caption2)
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                        }
                    }
                    .padding(.leading, 4)
                }

                DynamicIslandExpandedRegion(.trailing) {
                    VStack(alignment: .trailing, spacing: 1) {
                        if context.state.speedMbps > 0.05 {
                            Text(String(format: "%.1f MB/s", context.state.speedMbps))
                                .font(.caption.monospacedDigit().weight(.bold))
                                .foregroundStyle(accentColor(for: context.state.direction))
                        } else if context.state.direction == .sending || context.state.direction == .receiving {
                            Text("\(Int(context.state.progress * 100))%")
                                .font(.caption.monospacedDigit().weight(.bold))
                                .foregroundStyle(accentColor(for: context.state.direction))
                        } else {
                            Text(context.state.direction == .done ? "Done" : "Wi-Fi")
                                .font(.caption.weight(.bold))
                                .foregroundStyle(accentColor(for: context.state.direction))
                        }

                        if context.state.totalCount > 0 {
                            Text("\(context.state.completedCount)/\(context.state.totalCount)")
                                .font(.caption2.monospacedDigit())
                                .foregroundStyle(.secondary)
                        }
                    }
                    .padding(.trailing, 4)
                }

                DynamicIslandExpandedRegion(.center) {
                    VStack(alignment: .leading, spacing: 4) {
                        Text(context.state.headline)
                            .font(.subheadline.weight(.semibold))
                            .foregroundStyle(.white)
                            .lineLimit(1)
                        if context.state.direction == .sending || context.state.direction == .receiving {
                            ProgressView(value: min(max(context.state.progress, 0), 1))
                                .tint(accentColor(for: context.state.direction))
                        } else if !context.state.detailText.isEmpty {
                            Text(context.state.detailText)
                                .font(.caption2)
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                        }
                    }
                }

                DynamicIslandExpandedRegion(.bottom) {
                    HStack(spacing: 10) {
                        Link(destination: URL(string: "flashdrop://pick-photos")!) {
                            Label("Photos", systemImage: "photo.on.rectangle.angled")
                                .font(.caption.weight(.semibold))
                                .frame(maxWidth: .infinity)
                                .padding(.vertical, 7)
                                .background(Color.cyan.opacity(0.22), in: Capsule())
                                .foregroundStyle(.cyan)
                        }
                        Link(destination: URL(string: "flashdrop://pick-files")!) {
                            Label("Files", systemImage: "doc.fill")
                                .font(.caption.weight(.semibold))
                                .frame(maxWidth: .infinity)
                                .padding(.vertical, 7)
                                .background(Color.indigo.opacity(0.28), in: Capsule())
                                .foregroundStyle(.white)
                        }
                    }
                    .padding(.top, 2)
                }
            } compactLeading: {
                Image(systemName: iconName(for: context.state.direction))
                    .font(.caption.weight(.bold))
                    .foregroundStyle(accentColor(for: context.state.direction))
            } compactTrailing: {
                switch context.state.direction {
                case .sending, .receiving:
                    if context.state.speedMbps >= 1.0 {
                        Text(String(format: "%.0fM", context.state.speedMbps))
                            .font(.caption2.monospacedDigit().weight(.bold))
                            .foregroundStyle(accentColor(for: context.state.direction))
                    } else {
                        Text("\(Int(context.state.progress * 100))%")
                            .font(.caption2.monospacedDigit().weight(.bold))
                            .foregroundStyle(accentColor(for: context.state.direction))
                    }
                case .done:
                    Image(systemName: "checkmark")
                        .font(.caption2.weight(.bold))
                        .foregroundStyle(.green)
                case .error:
                    Image(systemName: "exclamationmark")
                        .font(.caption2.weight(.bold))
                        .foregroundStyle(.orange)
                case .ready:
                    Text("PC")
                        .font(.caption2.weight(.bold))
                        .foregroundStyle(.cyan)
                }
            } minimal: {
                if context.state.direction == .sending || context.state.direction == .receiving {
                    Gauge(value: min(max(context.state.progress, 0), 1)) {
                        Image(systemName: "bolt.fill")
                    }
                    .gaugeStyle(.accessoryCircularCapacity)
                    .tint(accentColor(for: context.state.direction))
                } else {
                    Image(systemName: iconName(for: context.state.direction))
                        .font(.caption2.weight(.bold))
                        .foregroundStyle(accentColor(for: context.state.direction))
                }
            }
            .widgetURL(URL(string: "flashdrop://open"))
        }
    }

    private func iconName(for direction: FlashTransferDirection) -> String {
        switch direction {
        case .ready: return "bolt.fill"
        case .sending: return "arrow.up.circle.fill"
        case .receiving: return "arrow.down.circle.fill"
        case .done: return "checkmark.circle.fill"
        case .error: return "exclamationmark.triangle.fill"
        }
    }

    private func accentColor(for direction: FlashTransferDirection) -> Color {
        switch direction {
        case .ready: return .cyan
        case .sending: return .cyan
        case .receiving: return .mint
        case .done: return .green
        case .error: return .orange
        }
    }
}

private struct LockScreenBannerView: View {
    let state: FlashDropActivityAttributes.ContentState

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                Image(systemName: state.direction == .receiving ? "arrow.down.circle.fill" : "bolt.fill")
                    .foregroundStyle(state.direction == .receiving ? .mint : .cyan)
                Text("FlashDrop • \(state.pcName)")
                    .font(.caption.weight(.bold))
                    .foregroundStyle(.secondary)
                Spacer()
                if state.speedMbps > 0.05 {
                    Text(String(format: "%.1f MB/s", state.speedMbps))
                        .font(.caption.monospacedDigit().weight(.bold))
                        .foregroundStyle(.cyan)
                }
            }

            Text(state.headline)
                .font(.subheadline.weight(.semibold))
                .foregroundStyle(.white)
                .lineLimit(1)

            if state.direction == .sending || state.direction == .receiving {
                ProgressView(value: min(max(state.progress, 0), 1))
                    .tint(state.direction == .receiving ? .mint : .cyan)
            } else if !state.detailText.isEmpty {
                Text(state.detailText)
                    .font(.caption)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }
        }
        .padding(14)
        .background(Color(red: 0.06, green: 0.08, blue: 0.14))
    }
}
