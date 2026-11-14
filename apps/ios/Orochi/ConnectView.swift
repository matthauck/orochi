import OrochiKit
import SwiftUI

/// Progress while connecting, or the error and what to do about it.
struct ConnectView: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        VStack(spacing: 0) {
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    switch model.state {
                    case .failed(let error):
                        failure(error)
                    default:
                        progress
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(24)
            }
            Divider()
            HStack {
                Button("Hosts") { model.closeSession() }
                Spacer()
                if case .failed = model.state, model.session != .demo {
                    Button("Edit host") {
                        if let p = model.activeProfile { model.editor = ProfileDraft(profile: p, isNew: false) }
                    }
                    Button("Try again") { model.retry() }
                        .buttonStyle(.borderedProminent)
                }
            }
            .padding()
        }
    }

    private var name: String {
        model.session == .demo ? "the demo" : (model.activeProfile?.name ?? "host")
    }

    @ViewBuilder private var progress: some View {
        HStack(spacing: 12) {
            ProgressView()
            Text("Connecting to \(name)").font(.title3.weight(.semibold))
        }
        if case .connecting(let p?) = model.state {
            Text("Step \(p.step) of \(p.steps)").font(.subheadline).foregroundStyle(.secondary)
            ForEach(1...max(p.steps, 1), id: \.self) { i in
                HStack(spacing: 8) {
                    Image(systemName: i < p.step ? "checkmark.circle.fill" : (i == p.step ? "circle.dotted" : "circle"))
                        .foregroundStyle(i <= p.step ? Color.accentColor : Color.secondary)
                    Text(i == p.step ? p.text : "").font(.callout)
                }
                .opacity(i == p.step || i < p.step ? 1 : 0.5)
            }
        } else if model.session != .demo {
            Text("Starting").font(.subheadline).foregroundStyle(.secondary)
        }
    }

    @ViewBuilder private func failure(_ error: TunnelError) -> some View {
        Image(systemName: "exclamationmark.triangle.fill")
            .font(.largeTitle)
            .foregroundStyle(.orange)
        Text(error.title).font(.title2.weight(.semibold))
        Text(error.hint).foregroundStyle(.secondary)
        if !error.detail.isEmpty {
            Text(error.detail)
                .font(.footnote.monospaced())
                .textSelection(.enabled)
                .padding(10)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(.quaternary, in: RoundedRectangle(cornerRadius: 8))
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
