import OrochiKit
import SwiftUI

/// Progress while connecting, or the error and what to do about it.
struct ConnectView: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        VStack(spacing: 0) {
            Spacer(minLength: 24)
            switch model.state {
            case .failed(let error):
                failure(error)
            default:
                progress
            }
            Spacer(minLength: 24)
            actions
        }
        .padding(24)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }

    private var name: String {
        model.session == .demo ? "the demo" : (model.activeProfile?.name ?? "host")
    }

    /// A connect that works takes about a second: until it has run for [`slowAfter`], show only a
    /// spinner and "Connecting". After that, the host, the current step and a Cancel button.
    @State private var slow = false
    private static let slowAfter: Duration = .seconds(3)

    private var progress: some View {
        VStack(spacing: 14) {
            ProgressView().controlSize(.large)
            Text(slow ? "Connecting to \(name)" : "Connecting").font(.title3.weight(.semibold))
            if slow {
                let step: TunnelProgress? = if case .connecting(let p?) = model.state { p } else { nil }
                Text(step?.text ?? "Starting…")
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
                    .contentTransition(.opacity)
                    .animation(.default, value: step?.step)
                if let step {
                    ProgressView(value: Double(step.step), total: Double(max(step.steps, 1)))
                        .frame(maxWidth: 160)
                        .animation(.default, value: step.step)
                }
            }
        }
        .multilineTextAlignment(.center)
        .animation(.easeInOut(duration: 0.2), value: slow)
        // Restarts each time the progress view appears (a new attempt, a retry after a failure).
        .task {
            slow = false
            try? await Task.sleep(for: Self.slowAfter)
            if !Task.isCancelled { slow = true }
        }
    }

    private func failure(_ error: TunnelError) -> some View {
        VStack(spacing: 12) {
            Image(systemName: "exclamationmark.triangle.fill")
                .font(.system(size: 40))
                .foregroundStyle(.orange)
            Text(error.title).font(.title3.weight(.semibold))
            Text(error.hint).font(.subheadline).foregroundStyle(.secondary)
            if !error.detail.isEmpty {
                Text(error.detail)
                    .font(.caption.monospaced())
                    .foregroundStyle(.secondary)
                    .textSelection(.enabled)
                    .multilineTextAlignment(.leading)
                    .lineLimit(6)
                    .padding(10)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(.quaternary, in: RoundedRectangle(cornerRadius: 10))
            }
        }
        .multilineTextAlignment(.center)
    }

    @ViewBuilder private var actions: some View {
        if case .failed = model.state {
            VStack(spacing: 10) {
                if model.session != .demo {
                    Button { model.retry() } label: { Text("Try again").frame(maxWidth: .infinity) }
                        .buttonStyle(.borderedProminent)
                        .controlSize(.large)
                    Button("Edit host") {
                        if let p = model.activeProfile { model.editor = ProfileDraft(profile: p, isNew: false) }
                    }
                    .frame(minHeight: 44)
                }
                Button("Hosts") { model.closeSession() }.frame(minHeight: 44)
            }
        } else {
            // Kept in the layout (hidden) so the spinner does not jump when it appears.
            Button("Cancel") { model.closeSession() }
                .frame(minHeight: 44)
                .opacity(slow ? 1 : 0)
                .disabled(!slow)
        }
    }
}

/// First connect: show what the host presented and ask before trusting it.
struct TrustHostKeySheet: View {
    @Environment(AppModel.self) private var model
    let pending: PendingTrust

    var body: some View {
        NavigationStack {
            VStack(alignment: .leading, spacing: 16) {
                Text("Trust this host?").font(.title2.weight(.semibold))
                Text("\(pending.profileName) presented a host key Orochi has not seen. Compare the fingerprint with the host's before trusting it.")
                    .foregroundStyle(.secondary)
                LabeledContent("Host", value: pending.profileName)
                VStack(alignment: .leading, spacing: 4) {
                    Text("Fingerprint").font(.caption).foregroundStyle(.secondary)
                    Text(pending.fingerprint)
                        .font(.callout.monospaced())
                        .textSelection(.enabled)
                }
                Spacer()
                Button {
                    model.trustPending()
                } label: {
                    Text("Trust and connect").frame(maxWidth: .infinity)
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.large)
                Button("Cancel", role: .cancel) { model.pendingTrust = nil }
                    .frame(maxWidth: .infinity)
            }
            .padding(24)
        }
        .presentationDetents([.medium])
    }
}
