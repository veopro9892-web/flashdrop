import SwiftUI

struct ContentView: View {
    @EnvironmentObject private var coordinator: TransferCoordinator
    @ObservedObject private var discovery: DiscoveryManager

    @State private var showPhotoPicker = false
    @State private var showDocumentPicker = false
    @State private var showQRScanner = false
    @State private var showManualConnect = false
    @State private var manualHostInput = ""

    init(discovery: DiscoveryManager) {
        self._discovery = ObservedObject(wrappedValue: discovery)
    }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(spacing: 16) {
                    connectionCard
                    actionButtons
                    togglesBar

                    if !coordinator.sendQueue.isEmpty {
                        sendQueueSection
                    }

                    receivedSection
                }
                .padding(.horizontal, 16)
                .padding(.vertical, 12)
            }
            .background(Color(red: 0.035, green: 0.051, blue: 0.086).ignoresSafeArea())
            .navigationTitle("FlashDrop")
            .toolbarColorScheme(.dark, for: .navigationBar)
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Button {
                        showQRScanner = true
                    } label: {
                        Image(systemName: "qrcode.viewfinder")
                            .font(.title3)
                            .foregroundStyle(.cyan)
                    }
                }
                ToolbarItem(placement: .topBarTrailing) {
                    Button {
                        discovery.refresh()
                        Task { await coordinator.checkPCOutboxNow(manual: true) }
                    } label: {
                        Image(systemName: "arrow.clockwise")
                            .foregroundStyle(.white)
                    }
                }
            }
            .sheet(isPresented: $showPhotoPicker) {
                PhotoPicker { item in
                    coordinator.enqueueOutgoing(item)
                }
            }
            .sheet(isPresented: $showDocumentPicker) {
                DocumentPicker { item in
                    coordinator.enqueueOutgoing(item)
                }
            }
            .fullScreenCover(isPresented: $showQRScanner) {
                QRCodeScannerSheet { scanned in
                    Task {
                        _ = await discovery.pairFromScannedString(scanned)
                    }
                }
            }
            .alert("Pair PC by IP", isPresented: $showManualConnect) {
                TextField("e.g. 192.168.0.102", text: $manualHostInput)
                    .keyboardType(.decimalPad)
                Button("Connect") {
                    let ip = manualHostInput
                    Task {
                        _ = await discovery.pairFromScannedString(ip)
                    }
                }
                Button("Cancel", role: .cancel) {}
            } message: {
                Text("Enter the IP address shown on your FlashDrop PC dashboard.")
            }
            .alert(
                "FlashDrop",
                isPresented: Binding(
                    get: { coordinator.lastErrorMessage != nil },
                    set: { if !$0 { coordinator.lastErrorMessage = nil } }
                )
            ) {
                Button("OK", role: .cancel) {}
            } message: {
                Text(coordinator.lastErrorMessage ?? "")
            }
            .onChange(of: coordinator.pendingPickerRoute) { route in
                guard let route else { return }
                coordinator.pendingPickerRoute = nil
                switch route {
                case .photos:
                    showPhotoPicker = true
                case .files:
                    showDocumentPicker = true
                }
            }
        }
        .preferredColorScheme(.dark)
    }

    private var connectionCard: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 12) {
                Circle()
                    .fill(discovery.selectedPC != nil ? Color.green : Color.orange)
                    .frame(width: 11, height: 11)
                    .shadow(color: discovery.selectedPC != nil ? .green : .orange, radius: 5)

                VStack(alignment: .leading, spacing: 2) {
                    if let pc = discovery.selectedPC {
                        Text(pc.name)
                            .font(.headline)
                            .foregroundStyle(.white)
                        Text("\(pc.host):\(String(pc.tcpPort)) • \(pc.source.rawValue)")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    } else {
                        Text(discovery.isScanning ? "Scanning Wi-Fi..." : "No PC Connected")
                            .font(.headline)
                            .foregroundStyle(.white)
                        Text(discovery.statusNote)
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                }

                Spacer()

                if coordinator.liveMbps > 0.05 {
                    Text(String(format: "%.1f MB/s", coordinator.liveMbps))
                        .font(.system(.subheadline, design: .monospaced).weight(.bold))
                        .padding(.horizontal, 10)
                        .padding(.vertical, 6)
                        .background(Color.cyan.opacity(0.18), in: Capsule())
                        .foregroundStyle(.cyan)
                } else {
                    Button("Enter IP") {
                        manualHostInput = discovery.selectedPC?.host ?? ""
                        showManualConnect = true
                    }
                    .font(.caption.weight(.semibold))
                    .buttonStyle(.bordered)
                    .tint(.cyan)
                }
            }

            if discovery.discoveredPCs.count > 1 {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 8) {
                        ForEach(discovery.discoveredPCs) { pc in
                            Button {
                                discovery.select(pc)
                            } label: {
                                Text("\(pc.name) (\(pc.host))")
                                    .font(.caption.weight(.semibold))
                                    .padding(.horizontal, 10)
                                    .padding(.vertical, 6)
                                    .background(
                                        discovery.selectedPC?.id == pc.id
                                            ? Color.cyan.opacity(0.25)
                                            : Color.white.opacity(0.08),
                                        in: Capsule()
                                    )
                            }
                            .foregroundStyle(.white)
                        }
                    }
                }
            }
        }
        .padding(16)
        .background(Color(red: 0.07, green: 0.095, blue: 0.15), in: RoundedRectangle(cornerRadius: 18))
        .overlay(
            RoundedRectangle(cornerRadius: 18)
                .stroke(Color.white.opacity(0.08), lineWidth: 1)
        )
    }

    private var actionButtons: some View {
        HStack(spacing: 12) {
            Button {
                showPhotoPicker = true
            } label: {
                VStack(spacing: 10) {
                    Image(systemName: "photo.on.rectangle.angled")
                        .font(.system(size: 30, weight: .semibold))
                    Text("Photos & Videos")
                        .font(.subheadline.weight(.bold))
                }
                .frame(maxWidth: .infinity)
                .padding(.vertical, 22)
                .background(
                    LinearGradient(
                        colors: [Color(red: 0.12, green: 0.65, blue: 0.96), Color(red: 0.18, green: 0.42, blue: 0.95)],
                        startPoint: .topLeading,
                        endPoint: .bottomTrailing
                    ),
                    in: RoundedRectangle(cornerRadius: 18)
                )
                .foregroundStyle(.white)
            }

            Button {
                showDocumentPicker = true
            } label: {
                VStack(spacing: 10) {
                    Image(systemName: "doc.fill.badge.plus")
                        .font(.system(size: 30, weight: .semibold))
                    Text("Files & PDFs")
                        .font(.subheadline.weight(.bold))
                }
                .frame(maxWidth: .infinity)
                .padding(.vertical, 22)
                .background(
                    LinearGradient(
                        colors: [Color(red: 0.35, green: 0.34, blue: 0.92), Color(red: 0.56, green: 0.25, blue: 0.88)],
                        startPoint: .topLeading,
                        endPoint: .bottomTrailing
                    ),
                    in: RoundedRectangle(cornerRadius: 18)
                )
                .foregroundStyle(.white)
            }
        }
    }

    private var togglesBar: some View {
        VStack(spacing: 10) {
            Toggle(isOn: $coordinator.pinToDynamicIsland) {
                Label("Dynamic Island Notch", systemImage: "capsule.tophalf.filled")
                    .font(.subheadline.weight(.medium))
            }
            .tint(.cyan)
            Divider().background(Color.white.opacity(0.08))
            Toggle(isOn: $coordinator.autoSendOnPick) {
                Label("Auto-Send on Pick", systemImage: "bolt.fill")
                    .font(.subheadline.weight(.medium))
            }
            .tint(.cyan)
            Divider().background(Color.white.opacity(0.08))
            Toggle(isOn: $coordinator.autoReceiveFromPC) {
                Label("Auto-Receive from PC", systemImage: "arrow.down.circle.fill")
                    .font(.subheadline.weight(.medium))
            }
            .tint(.mint)
            Divider().background(Color.white.opacity(0.08))
            Toggle(isOn: $coordinator.autoSaveMediaToPhotos) {
                Label("Auto-Save Received Photos/Videos", systemImage: "photo.badge.arrow.down")
                    .font(.subheadline.weight(.medium))
            }
            .tint(.mint)

            let queuedCount = coordinator.sendQueue.filter { $0.status == .queued }.count
            if queuedCount > 0 && !coordinator.isSending {
                Button {
                    coordinator.sendQueuedNow()
                } label: {
                    Label("Send Now (\(queuedCount))", systemImage: "paperplane.fill")
                        .font(.headline)
                        .frame(maxWidth: .infinity)
                        .padding(.vertical, 12)
                }
                .buttonStyle(.borderedProminent)
                .tint(.cyan)
                .padding(.top, 4)
            }
        }
        .padding(14)
        .background(Color(red: 0.07, green: 0.095, blue: 0.15), in: RoundedRectangle(cornerRadius: 16))
        .overlay(
            RoundedRectangle(cornerRadius: 16)
                .stroke(Color.white.opacity(0.08), lineWidth: 1)
        )
    }

    private var sendQueueSection: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text("Sent to PC")
                    .font(.headline)
                    .foregroundStyle(.white)
                Spacer()
                if coordinator.sendQueue.contains(where: { if case .failed = $0.status { return true }; return false }) {
                    Button("Retry Failed") {
                        coordinator.retryFailed()
                    }
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.orange)
                }
                if coordinator.sendQueue.contains(where: { $0.status.isFinished }) {
                    Button("Clear") {
                        coordinator.clearFinishedSent()
                    }
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)
                }
            }

            ForEach(coordinator.sendQueue) { item in
                SendItemRow(item: item)
            }
        }
    }

    private var receivedSection: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text("Received from PC")
                    .font(.headline)
                    .foregroundStyle(.white)
                Spacer()
                if coordinator.isCheckingPC {
                    ProgressView()
                        .tint(.mint)
                } else {
                    Button("Check PC") {
                        Task { await coordinator.checkPCOutboxNow(manual: true) }
                    }
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.mint)
                }
            }

            if coordinator.receivedItems.isEmpty {
                Text(coordinator.pcOutboxStatus)
                    .font(.footnote)
                    .foregroundStyle(.secondary)
                    .padding(14)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(Color(red: 0.07, green: 0.095, blue: 0.15), in: RoundedRectangle(cornerRadius: 14))
            } else {
                ForEach(coordinator.receivedItems) { item in
                    ReceivedItemRow(item: item) {
                        Task { await coordinator.downloadFromPC(item) }
                    } onSavePhotos: {
                        Task { await coordinator.saveToPhotoLibrary(item) }
                    }
                }
            }
        }
    }
}

private struct SendItemRow: View {
    @ObservedObject var item: TransferItem

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Text(item.fileName)
                    .font(.subheadline.weight(.semibold))
                    .lineLimit(1)
                    .foregroundStyle(.white)
                Spacer()
                statusLabel
            }

            if case .sending(let progress, _) = item.status {
                ProgressView(value: progress)
                    .tint(.cyan)
            }
        }
        .padding(12)
        .background(Color(red: 0.07, green: 0.095, blue: 0.15), in: RoundedRectangle(cornerRadius: 14))
        .overlay(
            RoundedRectangle(cornerRadius: 14)
                .stroke(Color.white.opacity(0.06), lineWidth: 1)
        )
    }

    @ViewBuilder
    private var statusLabel: some View {
        switch item.status {
        case .queued:
            Text(item.formattedSize)
                .font(.caption)
                .foregroundStyle(.secondary)
        case .sending(let progress, let mbps):
            Text(String(format: "%d%% • %.1f MB/s", Int(progress * 100), mbps))
                .font(.caption.monospacedDigit())
                .foregroundStyle(.cyan)
        case .sent(let duration, let mbps):
            Text(String(format: "Sent in %.2fs (%.1f MB/s)", duration, mbps))
                .font(.caption.monospacedDigit())
                .foregroundStyle(.green)
        case .failed(let msg):
            Text(msg)
                .font(.caption)
                .foregroundStyle(.red)
                .lineLimit(1)
        }
    }
}

private struct ReceivedItemRow: View {
    @ObservedObject var item: ReceivedItem
    let onDownload: () -> Void
    let onSavePhotos: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack {
                VStack(alignment: .leading, spacing: 2) {
                    Text(item.fileName)
                        .font(.subheadline.weight(.semibold))
                        .lineLimit(1)
                        .foregroundStyle(.white)
                    Text(item.formattedSize)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                Spacer()
                actionControl
            }

            if case .downloading(let progress, let mbps) = item.status {
                ProgressView(value: progress)
                    .tint(.mint)
                Text(String(format: "Receiving %d%% • %.1f MB/s", Int(progress * 100), mbps))
                    .font(.caption2.monospacedDigit())
                    .foregroundStyle(.mint)
            } else if case .failed(let err) = item.status {
                Text(err)
                    .font(.caption)
                    .foregroundStyle(.red)
            }
        }
        .padding(12)
        .background(Color(red: 0.07, green: 0.095, blue: 0.15), in: RoundedRectangle(cornerRadius: 14))
        .overlay(
            RoundedRectangle(cornerRadius: 14)
                .stroke(Color.white.opacity(0.06), lineWidth: 1)
        )
    }

    @ViewBuilder
    private var actionControl: some View {
        switch item.status {
        case .available, .failed:
            Button("Receive") {
                onDownload()
            }
            .font(.caption.weight(.bold))
            .buttonStyle(.borderedProminent)
            .tint(.mint)
        case .downloading:
            ProgressView()
                .tint(.mint)
        case .saved:
            HStack(spacing: 8) {
                if item.isMediaFile && !item.savedToPhotos {
                    Button("Save Photo") {
                        onSavePhotos()
                    }
                    .font(.caption.weight(.semibold))
                    .buttonStyle(.bordered)
                    .tint(.mint)
                } else if item.savedToPhotos {
                    Label("In Photos", systemImage: "checkmark.circle.fill")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(.green)
                }
                if let url = item.localURL {
                    ShareLink(item: url) {
                        Image(systemName: "square.and.arrow.up")
                            .font(.subheadline.weight(.semibold))
                    }
                    .buttonStyle(.bordered)
                    .tint(.cyan)
                }
            }
        }
    }
}
