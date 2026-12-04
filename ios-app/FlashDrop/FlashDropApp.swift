import SwiftUI

@main
struct FlashDropApp: App {
    @StateObject private var coordinator = TransferCoordinator()
    @Environment(\.scenePhase) private var scenePhase

    var body: some Scene {
        WindowGroup {
            ContentView(discovery: coordinator.discovery)
                .environmentObject(coordinator)
                .onAppear {
                    coordinator.start()
                }
                .onChange(of: scenePhase) { newPhase in
                    if newPhase == .active {
                        coordinator.discovery.refresh()
                        Task { await coordinator.checkPCOutboxNow() }
                    }
                }
        }
    }
}
