import SwiftUI

/// Plain opaque cover (no app content) for the app switcher snapshot.
struct PrivacyCover: View {
    var body: some View {
        ZStack {
            Color(.systemBackground).ignoresSafeArea()
            VStack(spacing: 12) {
                Image(systemName: "lock.shield.fill").font(.system(size: 56)).foregroundStyle(.tint)
                Text("Orochi").font(.title2.weight(.semibold))
            }
        }
    }
}

/// Shown while the app is locked. Auto-prompts once when it reaches the foreground; Unlock retries.
/// With no device passcode (or any other reason the device cannot authenticate) it blocks and says why.
struct AppLockView: View {
    @Environment(AppModel.self) private var model
    @Environment(\.scenePhase) private var scenePhase

    var body: some View {
        ZStack {
            Color(.systemBackground).ignoresSafeArea()
            VStack(spacing: 16) {
                Image(systemName: "lock.shield.fill").font(.system(size: 56)).foregroundStyle(.tint)
                Text("Orochi").font(.title2.weight(.semibold))
                if let issue = model.lockIssue {
                    Text(issue)
                        .font(model.lockNeedsPasscode ? .headline : .subheadline)
                        .multilineTextAlignment(.center)
                        .foregroundStyle(model.lockNeedsPasscode ? .primary : .secondary)
                        .padding(.horizontal, 32)
                } else {
                    Text("Locked").foregroundStyle(.secondary)
                }
                Button(model.lockNeedsPasscode ? "Try again" : "Unlock") { model.unlock() }
                    .buttonStyle(.borderedProminent)
                    .controlSize(.large)
            }
        }
        .onChange(of: scenePhase, initial: true) { _, phase in
            if phase == .active { model.autoPromptUnlock() }
        }
    }
}
