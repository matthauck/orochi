import CryptoKit
import Foundation

/// Why a connect failed, in the CLI's title/hint/detail shape (docs/remote.md `error` lines).
public enum TunnelError: Error, Sendable, Equatable {
    /// First connect: the host presented this key and nothing is trusted yet.
    case unknownHostKey(presented: String)
    /// The host's key differs from the trusted one.
    case hostKeyChanged(trusted: String, presented: String)
    case connectFailed(String)
    /// The phone's own key could not be loaded (Keychain locked or unavailable).
    case deviceKey(String)
    case authRejected
    case tokenFailed(exitStatus: Int?, output: String)
    case bindFailed(port: Int, detail: String)
    case daemonUnreachable(String)
    case timedOut(String)
    case closed

    public var title: String {
        switch self {
        case .unknownHostKey: "Unknown host key"
        case .hostKeyChanged: "The host key changed"
        case .connectFailed: "Could not reach the host"
        case .deviceKey: "The device key is unavailable"
        case .authRejected: "SSH login was refused"
        case .tokenFailed: "Could not read the daemon's token"
        case .bindFailed: "Could not open the local port"
        case .daemonUnreachable: "The orochi daemon is not answering"
        case .timedOut: "Timed out"
        case .closed: "The connection closed"
        }
    }

    public var hint: String {
        switch self {
        case .unknownHostKey: "Check the fingerprint against the host (`ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub`) before trusting it."
        case .hostKeyChanged: "If the host was reinstalled, forget the old key in the host's settings. Otherwise someone may be intercepting the connection."
        case .connectFailed: "Is the VPN up, and the host name and port right?"
        case .deviceKey: "Unlock the phone and try again. Nothing was sent to the host."
        case .authRejected: "Copy the authorized_keys line (Device key) into ~/.ssh/authorized_keys on the host."
        case .tokenFailed: "Is orochi installed on the host? Set the token command if it is not on the login shell's PATH."
        case .bindFailed: "Another host profile may use the same local port; rename one."
        case .daemonUnreachable: "Start it on the host (`orochi service install`, or `orochi daemon`)."
        case .timedOut, .closed: "Try again."
        }
    }

    public var detail: String {
        switch self {
        case .unknownHostKey(let k): "Fingerprint \(HostKeyFingerprint.sha256(openSSH: k) ?? k)"
        case .hostKeyChanged(let t, let p):
            "Trusted \(HostKeyFingerprint.sha256(openSSH: t) ?? t)\nPresented \(HostKeyFingerprint.sha256(openSSH: p) ?? p)"
        case .connectFailed(let d), .deviceKey(let d), .daemonUnreachable(let d), .timedOut(let d): d
        case .authRejected, .closed: ""
        case .tokenFailed(let s, let out):
            [s.map { "exit status \($0)" }, out.isEmpty ? nil : out].compactMap { $0 }.joined(separator: "\n")
        case .bindFailed(let port, let d): "127.0.0.1:\(port): \(d)"
        }
    }
}

public enum HostKeyFingerprint {
    /// OpenSSH-style `SHA256:<base64, no padding>` of the key blob in `type base64 [comment]`.
    public static func sha256(openSSH: String) -> String? {
        let parts = openSSH.split(separator: " ")
        guard parts.count >= 2, let blob = Data(base64Encoded: String(parts[1])) else { return nil }
        let digest = SHA256.hash(data: blob)
        return "SHA256:" + Data(digest).base64EncodedString().replacingOccurrences(of: "=", with: "")
    }
}
