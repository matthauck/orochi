import OrochiKit
import SwiftUI

struct ProfileEditor: View {
    @Environment(AppModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var profile: HostProfile
    private let draft: ProfileDraft

    init(draft: ProfileDraft) {
        self.draft = draft
        _profile = State(initialValue: draft.profile)
    }

    private var problems: [String] { profile.problems(among: model.profiles) }

    var body: some View {
        NavigationStack {
            Form {
                Section("Host") {
                    TextField("Name", text: $profile.name)
                        .textInputAutocapitalization(.never).autocorrectionDisabled()
                    TextField("Host", text: $profile.host)
                        .textInputAutocapitalization(.never).autocorrectionDisabled().keyboardType(.URL)
                    LabeledContent("SSH port") {
                        TextField("22", value: $profile.port, format: .number.grouping(.never))
                            .keyboardType(.numberPad).multilineTextAlignment(.trailing)
                    }
                    TextField("User", text: $profile.user)
                        .textInputAutocapitalization(.never).autocorrectionDisabled()
                    LabeledContent("Daemon port") {
                        TextField("7878", value: $profile.daemonPort, format: .number.grouping(.never))
                            .keyboardType(.numberPad).multilineTextAlignment(.trailing)
                    }
                }
                if !problems.isEmpty {
                    Section {
                        ForEach(problems, id: \.self) { p in
                            Label(p, systemImage: "exclamationmark.circle").foregroundStyle(.red).font(.callout)
                        }
                    }
                }
                Section("Advanced") {
                    VStack(alignment: .leading, spacing: 4) {
                        Text("Token command").font(.caption).foregroundStyle(.secondary)
                        TextField(HostProfile.defaultTokenCommand, text: tokenCommand, axis: .vertical)
                            .font(.footnote.monospaced())
                            .textInputAutocapitalization(.never).autocorrectionDisabled()
                    }
                    if let key = profile.trustedHostKey {
                        VStack(alignment: .leading, spacing: 4) {
                            Text("Trusted host key").font(.caption).foregroundStyle(.secondary)
                            Text(HostKeyFingerprint.sha256(openSSH: key) ?? key)
                                .font(.footnote.monospaced()).textSelection(.enabled)
                        }
                        Button("Forget host key", role: .destructive) { profile.trustedHostKey = nil }
                    } else {
                        Text("No host key trusted yet; you are asked on the first connect.")
                            .font(.footnote).foregroundStyle(.secondary)
                    }
                }
            }
            .navigationTitle(draft.isNew ? "Add host" : "Edit host")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") {
                        model.save(draft, profile: profile)
                        dismiss()
                    }
                    .disabled(!problems.isEmpty)
                }
            }
        }
    }

    private var tokenCommand: Binding<String> {
        Binding(
            get: { profile.tokenCommand ?? "" },
            set: { profile.tokenCommand = $0.isEmpty ? nil : $0 })
    }
}
