// API contract between OrochiKit and the iOS app. The bodies here are STUBS; the OrochiKit
// implementation replaces them (keeping these signatures) and deletes this comment.
import CryptoKit
import Foundation

// MARK: - Device key

/// This phone's SSH key: a P-256 key in the Secure Enclave (non-exportable, usable whenever the
/// device is unlocked, no biometry prompt), or a software key where there is no Secure Enclave
/// (simulator, tests). Created once, on first use; never imported or exported.
public struct DeviceKey: Sendable {
    /// True for a Secure Enclave key.
    public let isHardwareBacked: Bool
    /// `ecdsa-sha2-nistp256 AAAA... orochi-ios`
    public var publicKeyOpenSSH: String { fatalError("stub") }
    /// `SHA256:...` of the public key.
    public var fingerprint: String { HostKeyFingerprint.sha256(openSSH: publicKeyOpenSSH) ?? "" }
}

/// Where the key's persistent form lives. The Keychain in the app; in memory in tests.
public protocol DeviceKeyStorage: Sendable {
    func load() throws -> Data?
    func save(_ data: Data) throws
    func delete() throws
}

public enum DeviceKeyStore {
    /// Load the key, creating (and saving) it on first use. Uses the Secure Enclave when
    /// `SecureEnclave.isAvailable` and `allowSecureEnclave`, else a software P-256 key.
    public static func loadOrCreate(storage: DeviceKeyStorage, allowSecureEnclave: Bool = true) throws -> DeviceKey {
        fatalError("stub")
    }
}

/// Keychain storage: a generic password item, `kSecAttrAccessibleWhenUnlockedThisDeviceOnly`,
/// not synced. For a Secure Enclave key the stored bytes are its `dataRepresentation`, an
/// encrypted handle only this device's Secure Enclave can use.
public struct KeychainKeyStorage: DeviceKeyStorage {
    public init(service: String = "dev.orochi.ios.device-key") {}
    public func load() throws -> Data? { fatalError("stub") }
    public func save(_ data: Data) throws { fatalError("stub") }
    public func delete() throws { fatalError("stub") }
}

// MARK: - SSH tunnel

/// One step of a connect, like the CLI's `progress` lines.
public struct TunnelProgress: Sendable, Equatable {
    public let step: Int
    public let steps: Int
    public let text: String
}

/// A live tunnel: the daemon is at `url` (http://127.0.0.1:<profile.localPort>), `token` is its
/// bearer token, `hostKey` the key the host presented (OpenSSH format).
public struct TunnelEndpoint: Sendable, Equatable {
    public let url: URL
    public let token: String
    public let hostKey: String
}

/// SSH connection to one host profile: verifies the host key against `profile.trustedHostKey`,
/// logs in with the device key, runs the token command, then serves `127.0.0.1:<localPort>` in
/// this process, forwarding each accepted connection over a `direct-tcpip` channel to
/// `127.0.0.1:<daemonPort>` on the host, and checks `GET /api/health` through it.
/// All failures are `TunnelError`.
public final class SSHTunnel: @unchecked Sendable {
    public init(profile: HostProfile, key: DeviceKey) {}

    /// Connect (steps: connect + host key, sign in, read token, open local port + health check).
    /// Calling it again after `stop()` or a drop reconnects.
    public func start(progress: @escaping @Sendable (TunnelProgress) -> Void = { _ in }) async throws -> TunnelEndpoint {
        fatalError("stub")
    }

    /// Close the listener, all forwarded connections and the SSH connection.
    public func stop() async {}

    /// True while the SSH connection is up.
    public var isConnected: Bool { false }

    /// Called (on any thread) once when an established connection drops, not after `stop()`.
    public var onDrop: (@Sendable (TunnelError) -> Void)?
}

// MARK: - Demo mode

/// Serves a directory (the bundled web client) over http on 127.0.0.1:<port>, with an SPA
/// fallback to index.html; `/api/*` answers a JSON `not_found`. Demo mode loads the web client
/// from it with the client's built-in mock backend (`localStorage['orochi.mock'] = '1'`).
public final class StaticFileServer: @unchecked Sendable {
    public init(root: URL, port: Int) {}
    /// Bind and serve; returns `http://127.0.0.1:<port>/`.
    public func start() async throws -> URL { fatalError("stub") }
    public func stop() async {}
}

/// Fixed port for demo mode (outside the 17800-17999 profile range).
public let demoPort = 17790
