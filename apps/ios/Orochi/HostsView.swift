import OrochiKit
import SwiftUI

struct HostsView: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        NavigationStack {
            List {
                if let last = model.lastProfile {
                    Section {
                        Button { model.open(last) } label: {
                            Label("Reconnect to \(last.name)", systemImage: "arrow.clockwise")
                        }
                    }
                }
                Section("Hosts") {
                    ForEach(model.profiles) { profile in
                        Button { model.open(profile) } label: { HostRow(profile: profile, isLast: profile.id == model.lastProfileID) }
                            .buttonStyle(.plain)
                            .swipeActions(edge: .trailing) {
                                Button(role: .destructive) { model.delete(profile) } label: {
                                    Label("Delete", systemImage: "trash")
                                }
                                Button { model.editor = ProfileDraft(profile: profile, isNew: false) } label: {
                                    Label("Edit", systemImage: "pencil")
                                }
                                .tint(.blue)
                            }
                    }
                    Button { model.editor = model.newDraft() } label: {
                        Label("Add host", systemImage: "plus")
                    }
                }
                Section {
                    NavigationLink {
                        DeviceKeyView()
                    } label: {
                        Label("Device key", systemImage: "key")
                    }
                    Button { model.startDemo() } label: {
                        Label("Try the demo", systemImage: "play.circle")
                    }
                } footer: {
                    Text("The demo runs the web client against built-in sample data; no host needed.")
                }
            }
            .navigationTitle("Orochi")
        }
    }
}

private struct HostRow: View {
    let profile: HostProfile
    let isLast: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(profile.name).font(.headline).foregroundStyle(.primary)
            Text("\(profile.user)@\(profile.host)" + (profile.port == 22 ? "" : ":\(profile.port)"))
                .font(.subheadline).foregroundStyle(.secondary)
            Text(status).font(.caption).foregroundStyle(.secondary)
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .contentShape(Rectangle())
    }

    private var status: String {
        let key = profile.trustedHostKey == nil ? "Host key not trusted yet" : "Host key trusted"
        return isLast ? "Last used · \(key)" : key
    }
}
