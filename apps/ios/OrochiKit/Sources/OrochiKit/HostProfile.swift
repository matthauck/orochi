import Foundation

/// A daemon reachable over SSH: the phone's counterpart of an `ssh` profile in `profiles.toml`
/// (docs/remote.md). Holds no secrets: the key lives in the Secure Enclave, the token is read
/// over SSH on every connect and kept only in memory.
public struct HostProfile: Codable, Identifiable, Hashable, Sendable {
    public var id: UUID
    /// `[a-z0-9_-]+`, unique; also picks the stable local port.
    public var name: String
    public var host: String
    public var port: Int
    public var user: String
    /// The daemon's port on the remote's loopback.
    public var daemonPort: Int
    /// Remote command that prints the token; nil = the CLI's default (`DEFAULT_TOKEN_CMD`).
    public var tokenCommand: String?
    /// The trusted host key, OpenSSH format (`ssh-ed25519 AAAA...`); nil until first connect.
    public var trustedHostKey: String?

    public init(
        id: UUID = UUID(), name: String, host: String, port: Int = 22, user: String,
        daemonPort: Int = 7878, tokenCommand: String? = nil, trustedHostKey: String? = nil
    ) {
        self.id = id
        self.name = name
        self.host = host
        self.port = port
        self.user = user
        self.daemonPort = daemonPort
        self.tokenCommand = tokenCommand
        self.trustedHostKey = trustedHostKey
    }

    /// Port of the in-app listener: same rule as the CLI (`default_local_port`), so a profile
    /// keeps its web origin, and with it the web client's stored settings, across launches.
    public var localPort: Int { Self.localPort(for: name) }

    public var effectiveTokenCommand: String {
        let c = tokenCommand?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        return c.isEmpty ? Self.defaultTokenCommand : c
    }

    /// Like `orochi-cli/src/tunnel.rs` `DEFAULT_TOKEN_CMD`: a login shell, so the remote's
    /// profile PATH applies, plus the usual install dirs. It mints a mobile-scope client session;
    /// the token is the last non-empty line of its output.
    public static let defaultTokenCommand =
        #"exec "${SHELL:-/bin/sh}" -lc 'PATH="$HOME/.local/bin:$HOME/.cargo/bin:$PATH"; orochi session new --client ios --scope mobile'"#

    public static func localPort(for name: String) -> Int {
        17800 + Int(fnv1a32(name) % 200)
    }

    /// Validation errors for the editor; empty when the profile is usable.
    public func problems(among others: [HostProfile]) -> [String] {
        var out: [String] = []
        if !Self.validName(name) { out.append("Name must be 1-40 characters of a-z, 0-9, - or _.") }
        if others.contains(where: { $0.id != id && $0.name == name }) { out.append("Another host is named \(name).") }
        if let clash = others.first(where: { $0.id != id && $0.name != name && $0.localPort == localPort }) {
            out.append("\(name) and \(clash.name) map to the same local port; rename one.")
        }
        if host.trimmingCharacters(in: .whitespaces).isEmpty { out.append("Host is required.") }
        if user.trimmingCharacters(in: .whitespaces).isEmpty { out.append("User is required.") }
        if !(1...65535).contains(port) { out.append("SSH port must be 1-65535.") }
        if !(1...65535).contains(daemonPort) { out.append("Daemon port must be 1-65535.") }
        return out
    }

    public static func validName(_ n: String) -> Bool {
        !n.isEmpty && n.utf8.count <= 40
            && n.utf8.allSatisfy { (97...122).contains($0) || (48...57).contains($0) || $0 == 45 || $0 == 95 }
    }
}

func fnv1a32(_ s: String) -> UInt32 {
    var h: UInt32 = 0x811c_9dc5
    for b in s.utf8 {
        h ^= UInt32(b)
        h = h &* 0x0100_0193
    }
    return h
}

/// The token in the token command's output: its last non-empty line (a login shell's profile
/// may print before it), which must be one word. Same rule as the CLI's `parse_token`.
public func parseToken(_ out: String) -> String? {
    guard let last = out.split(whereSeparator: \.isNewline)
        .map({ $0.trimmingCharacters(in: .whitespaces) })
        .last(where: { !$0.isEmpty })
    else { return nil }
    return last.contains(where: \.isWhitespace) ? nil : last
}

/// `authorized_keys` line for this phone's key that only allows reading the token and reaching
/// the daemon port: no shell, no other TCP forwards. `orochi` must be at `orochiPath` on the host.
///
/// `port-forwarding` allows both directions, so each needs its own limit. `permitlisten` cannot
/// say "none" (sshd rejects the whole line); port 1 on localhost is one only root can listen on.
/// Neither option covers listening on a Unix socket: that takes `sshd_config` (docs/ios.md).
public func restrictedAuthorizedKeysLine(publicKey: String, daemonPort: Int = 7878, orochiPath: String = "~/.local/bin/orochi") -> String {
    #"restrict,port-forwarding,permitopen="127.0.0.1:\#(daemonPort)",permitlisten="localhost:1",command="\#(orochiPath) session new --client ios --scope mobile" \#(publicKey)"#
}
