import OrochiKit
import SwiftUI

@main
struct OrochiApp: App {
    @State private var model = AppModel()

    var body: some Scene {
        WindowGroup {
            RootView()
                .environment(model)
                .onOpenURL { model.handle(url: $0) }
        }
    }
}

struct RootView: View {
    @Environment(AppModel.self) private var model
    @Environment(\.scenePhase) private var scenePhase

    var body: some View {
        @Bindable var model = model
        Group {
            switch model.session {
            case nil:
                HostsView()
            case .some:
                if model.webHost != nil {
                    DaemonView()
                } else {
                    ConnectView()
                }
            }
        }
        .accessibilityHidden(model.isLocked)
        .overlay {
            // Opaque cover: while locked, and whenever the app is inactive or in the background
            // (so the app-switcher snapshot shows no content). The views underneath stay alive.
            if model.isLocked {
                AppLockView()
            } else if scenePhase != .active {
                PrivacyCover()
            }
        }
        .onChange(of: scenePhase) { _, phase in model.scenePhaseChanged(phase) }
        .sheet(item: $model.editor) { draft in
            ProfileEditor(draft: draft)
        }
        .sheet(item: $model.pendingTrust) { pending in
            TrustHostKeySheet(pending: pending)
        }
        .alert(
            "Orochi",
            isPresented: Binding(get: { model.alertMessage != nil }, set: { if !$0 { model.alertMessage = nil } })
        ) {
            Button("OK", role: .cancel) {}
        } message: {
            Text(model.alertMessage ?? "")
        }
    }
}
