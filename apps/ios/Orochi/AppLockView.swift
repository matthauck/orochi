import SwiftUI

/// The app icon's dark gradient, so the logo sits on the lock screens like it does on the home screen.
private struct BrandBackground: View {
    var body: some View {
        LinearGradient(
            colors: [Color(red: 0x2c / 255, green: 0x31 / 255, blue: 0x3a / 255),
                     Color(red: 0x1a / 255, green: 0x1d / 255, blue: 0x22 / 255)],
            startPoint: .top, endPoint: .bottom
        )
        .ignoresSafeArea()
    }
}

/// The app icon artwork with the home screen's continuous corners, and the app name under it.
private struct BrandMark: View {
    var body: some View {
        VStack(spacing: 14) {
            Image("OrochiLogo")
                .resizable()
                .interpolation(.high)
                .frame(width: 112, height: 112)
                .clipShape(RoundedRectangle(cornerRadius: 25, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: 25, style: .continuous)
                        .strokeBorder(Color.white.opacity(0.08), lineWidth: 1)
                )
                .shadow(color: .black.opacity(0.4), radius: 12, y: 6)
                .accessibilityHidden(true)
            Text("Orochi").font(.title2.weight(.semibold))
        }
    }
}

/// Plain opaque cover (no app content) for the app switcher snapshot.
struct PrivacyCover: View {
    var body: some View {
        ZStack {
            BrandBackground()
            BrandMark()
        }
        .environment(\.colorScheme, .dark)
    }
}

/// Shown while the app is locked. Auto-prompts once when it reaches the foreground; Unlock retries.
/// With no device passcode (or any other reason the device cannot authenticate) it blocks and says why.
struct AppLockView: View {
    @Environment(AppModel.self) private var model
    @Environment(\.scenePhase) private var scenePhase

    var body: some View {
        ZStack {
            BrandBackground()
            VStack(spacing: 16) {
                BrandMark()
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
                    .padding(.top, 8)
            }
        }
        .environment(\.colorScheme, .dark)
        .onChange(of: scenePhase, initial: true) { _, phase in
            if phase == .active { model.autoPromptUnlock() }
        }
    }
}
