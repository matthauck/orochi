import OrochiKit
import SwiftUI

/// The daemon's web client, full screen under a compact bar.
struct DaemonView: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 10) {
                Button {
                    model.closeSession()
                } label: {
                    Label("Hosts", systemImage: "chevron.left")
                        .labelStyle(.titleAndIcon)
                }
                Spacer()
                Circle().fill(dotColor).frame(width: 8, height: 8)
                Text(title).font(.subheadline.weight(.medium))
                Spacer()
                // Balances the back button so the title stays centered.
                Label("Hosts", systemImage: "chevron.left").labelStyle(.titleAndIcon).hidden()
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 8)
            .background(.bar)
            if let host = model.webHost {
                DaemonWebView(host: host)
            }
        }
        .accessibilityElement(children: .contain)
    }

    private var title: String {
        switch model.session {
        case .demo: "demo"
        default: model.activeProfile?.name ?? ""
        }
    }

    private var dotColor: Color {
        switch model.state {
        case .reconnecting: .orange
        case .failed: .red
        default: .green
        }
    }
}
