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
                .onOpenURL { url in
                    coordinator.handleDeepLink(url)
                }
                .onChange(of: scenePhase) { newPhase in
                    if newPhase == .active {
                        coordinator.discovery.refresh()
                        coordinator.syncDynamicIslandIfIdle()
                        Task { await coordinator.checkPCOutboxNow(manual: false) }
                    }
                }
        }
    }
}
