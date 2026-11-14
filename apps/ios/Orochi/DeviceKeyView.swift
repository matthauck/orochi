import OrochiKit
import SwiftUI
import UIKit

/// This phone's SSH key. Loaded (or created) only when this screen opens.
struct DeviceKeyView: View {
    @Environment(AppModel.self) private var model
    @State private var key: DeviceKey?
    @State private var error: String?
    @State private var copied: String?

    var body: some View {
        List {
            if let key {
                let pub = key.publicKeyOpenSSH
                Section {
                    LabeledContent("Type", value: key.isHardwareBacked ? "Hardware key (Secure Enclave)" : "Software key (simulator)")
                    VStack(alignment: .leading, spacing: 4) {
                        Text("Fingerprint").font(.caption).foregroundStyle(.secondary)
                        Text(key.fingerprint).font(.footnote.monospaced()).textSelection(.enabled)
                    }
                }
                Section("Public key") {
                    Text(pub).font(.footnote.monospaced()).textSelection(.enabled)
                    Button { copy(pub, label: "Public key") } label: { Label("Copy public key", systemImage: "doc.on.doc") }
                    Button {
                        copy(restrictedAuthorizedKeysLine(publicKey: pub), label: "authorized_keys line")
                    } label: {
                        Label("Copy restricted authorized_keys line", systemImage: "lock.doc")
                    }
                    ShareLink(item: pub) { Label("Share public key", systemImage: "square.and.arrow.up") }
                    if let copied {
                        Text("Copied: \(copied)").font(.footnote).foregroundStyle(.secondary)
                    }
                }
                Section {
                    Text("Add the public key to ~/.ssh/authorized_keys on each host. The restricted line is safer: it lets this phone sign in to orochi as a mobile client (no shell, no approvals, agents run in auto mode) and forward to the daemon port (7878); nothing else. It expects orochi at ~/.local/bin/orochi.")
                        .font(.footnote).foregroundStyle(.secondary)
                }
            } else if let error {
                Section {
                    Label("Could not load the device key", systemImage: "exclamationmark.triangle").foregroundStyle(.orange)
                    Text(error).font(.footnote.monospaced())
                }
            } else {
                ProgressView()
            }
        }
        .navigationTitle("Device key")
        .navigationBarTitleDisplayMode(.inline)
        .task { load() }
    }

    private func load() {
        guard key == nil else { return }
        do {
            key = try model.loadDeviceKey()
        } catch {
            self.error = error.localizedDescription
        }
    }

    private func copy(_ text: String, label: String) {
        UIPasteboard.general.string = text
        copied = label
    }
}
