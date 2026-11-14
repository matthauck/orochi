import OrochiKit
import SwiftUI

/// The daemon's web client, edge to edge. It has its own top bar (with a host button that goes
/// back to the host list); native UI only appears over it when the connection is not healthy.
struct DaemonView: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        ZStack(alignment: .top) {
            Color(.systemBackground).ignoresSafeArea()
            if let host = model.webHost {
                // Edge to edge (the page pads for the notch and home indicator), but not under the
                // keyboard: the web view shrinks above it and its accessory bar, so the composer
                // stays visible and iOS does not scroll the whole page up.
                DaemonWebView(host: host).ignoresSafeArea(.container)
            }
            // Respects the safe area; the 52pt clears the web client's own 48pt top bar.
            banner
        }
        .accessibilityElement(children: .contain)
    }

    private var name: String {
        model.session == .demo ? "demo" : (model.activeProfile?.name ?? "host")
    }

    @ViewBuilder private var banner: some View {
        switch model.state {
        case .reconnecting:
            HStack(spacing: 10) {
                ProgressView()
                Text("Reconnecting to \(name)…").font(.subheadline.weight(.medium))
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 10)
            .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 12))
            .padding(.horizontal, 12)
            .padding(.top, 52)
            .transition(.move(edge: .top).combined(with: .opacity))
        case .failed(let error):
            VStack(alignment: .leading, spacing: 8) {
                Label(error.title, systemImage: "exclamationmark.triangle.fill")
                    .font(.subheadline.weight(.semibold))
                    .foregroundStyle(.orange)
                Text(error.hint).font(.footnote).foregroundStyle(.secondary)
                if !error.detail.isEmpty {
                    Text(error.detail).font(.caption.monospaced()).foregroundStyle(.secondary).lineLimit(3)
                }
                HStack {
                    Button("Hosts") { model.closeSession() }
                    Spacer()
                    if model.session != .demo {
                        Button("Try again") { model.retry() }.buttonStyle(.borderedProminent)
                    }
                }
                .frame(minHeight: 44)
            }
            .padding(14)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 12))
            .padding(.horizontal, 12)
            .padding(.top, 52)
            .transition(.move(edge: .top).combined(with: .opacity))
        default:
            EmptyView()
        }
    }
}
