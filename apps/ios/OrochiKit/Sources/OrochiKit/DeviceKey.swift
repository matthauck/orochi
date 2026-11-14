import CryptoKit
import Foundation
import NIOSSH
import Security

// MARK: - Device key

/// This phone's SSH key: a P-256 key in the Secure Enclave (non-exportable, usable whenever the
/// device is unlocked, no biometry prompt), or a software key where there is no Secure Enclave
/// (simulator, tests). Created once, on first use; never imported or exported.
public struct DeviceKey: Sendable {
    /// True for a Secure Enclave key.
    public let isHardwareBacked: Bool
    /// The key as NIOSSH uses it. Internal so the app need not import NIOSSH.
    let nioKey: NIOSSHPrivateKey

    init(nioKey: NIOSSHPrivateKey, isHardwareBacked: Bool) {
        self.nioKey = nioKey
        self.isHardwareBacked = isHardwareBacked
    }

    /// `ecdsa-sha2-nistp256 AAAA... orochi-ios`
    public var publicKeyOpenSSH: String { String(openSSHPublicKey: nioKey.publicKey) + " orochi-ios" }
    /// `SHA256:...` of the public key.
    public var fingerprint: String { HostKeyFingerprint.sha256(openSSH: publicKeyOpenSSH) ?? "" }
}

/// Where the key's persistent form lives. The Keychain in the app; in memory in tests.
public protocol DeviceKeyStorage: Sendable {
    func load() throws -> Data?
    func save(_ data: Data) throws
    func delete() throws
}

public enum DeviceKeyError: Error, Sendable, Equatable, CustomStringConvertible {
    /// A Keychain call failed with this status.
    case keychain(OSStatus)
    /// The stored key is unreadable. Never replaced automatically: a new key would lock the
    /// user out of every host that trusts the old one.
    case corrupt(String)
    /// The stored key lives in a Secure Enclave this device does not have.
    case secureEnclaveUnavailable
    case creationFailed(String)

    public var description: String {
        switch self {
        case .keychain(let s): "Keychain error \(s)"
        case .corrupt(let d): "The stored device key is unreadable (\(d))"
        case .secureEnclaveUnavailable: "The stored device key needs a Secure Enclave this device does not have"
        case .creationFailed(let d): "Could not create the device key: \(d)"
        }
    }
}

public enum DeviceKeyStore {
    private static let tagEnclave: UInt8 = 1
    private static let tagSoftware: UInt8 = 2

    /// Load the key, creating (and saving) it on first use. Uses the Secure Enclave when
    /// `SecureEnclave.isAvailable` and `allowSecureEnclave`, else a software P-256 key.
    public static func loadOrCreate(storage: DeviceKeyStorage, allowSecureEnclave: Bool = true) throws -> DeviceKey {
        if let blob = try storage.load() { return try decode(blob) }

        let key: DeviceKey
        let blob: Data
        if SecureEnclave.isAvailable && allowSecureEnclave {
            var cfError: Unmanaged<CFError>?
            guard
                let access = SecAccessControlCreateWithFlags(
                    nil, kSecAttrAccessibleWhenUnlockedThisDeviceOnly, .privateKeyUsage, &cfError)
            else {
                throw DeviceKeyError.creationFailed(cfError?.takeRetainedValue().localizedDescription ?? "access control")
            }
            do {
                let k = try SecureEnclave.P256.Signing.PrivateKey(accessControl: access)
                key = DeviceKey(nioKey: NIOSSHPrivateKey(secureEnclaveP256Key: k), isHardwareBacked: true)
                blob = Data([tagEnclave]) + k.dataRepresentation
            } catch {
                throw DeviceKeyError.creationFailed("\(error)")
            }
        } else {
            let k = P256.Signing.PrivateKey()
            key = DeviceKey(nioKey: NIOSSHPrivateKey(p256Key: k), isHardwareBacked: false)
            blob = Data([tagSoftware]) + k.rawRepresentation
        }
        try storage.save(blob)
        return key
    }

    private static func decode(_ blob: Data) throws -> DeviceKey {
        guard let tag = blob.first else { throw DeviceKeyError.corrupt("empty") }
        let body = blob.dropFirst()
        switch tag {
        case tagEnclave:
            guard SecureEnclave.isAvailable else { throw DeviceKeyError.secureEnclaveUnavailable }
            do {
                let k = try SecureEnclave.P256.Signing.PrivateKey(dataRepresentation: Data(body))
                return DeviceKey(nioKey: NIOSSHPrivateKey(secureEnclaveP256Key: k), isHardwareBacked: true)
            } catch {
                throw DeviceKeyError.corrupt("\(error)")
            }
        case tagSoftware:
            do {
                let k = try P256.Signing.PrivateKey(rawRepresentation: Data(body))
                return DeviceKey(nioKey: NIOSSHPrivateKey(p256Key: k), isHardwareBacked: false)
            } catch {
                throw DeviceKeyError.corrupt("\(error)")
            }
        default:
            throw DeviceKeyError.corrupt("unknown format \(tag)")
        }
    }
}

/// Keychain storage: a generic password item, `kSecAttrAccessibleWhenUnlockedThisDeviceOnly`,
/// not synced. For a Secure Enclave key the stored bytes are its `dataRepresentation`, an
/// encrypted handle only this device's Secure Enclave can use.
public struct KeychainKeyStorage: DeviceKeyStorage {
    private let service: String
    private static let account = "device-key"

    public init(service: String = "dev.orochi.ios.device-key") {
        self.service = service
    }

    private var query: [String: Any] {
        var q: [String: Any] = [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: Self.account,
            kSecAttrSynchronizable as String: false,
        ]
        #if os(macOS)
        q[kSecUseDataProtectionKeychain as String] = true
        #endif
        return q
    }

    public func load() throws -> Data? {
        var q = query
        q[kSecReturnData as String] = true
        q[kSecMatchLimit as String] = kSecMatchLimitOne
        var out: CFTypeRef?
        let status = SecItemCopyMatching(q as CFDictionary, &out)
        if status == errSecItemNotFound { return nil }
        guard status == errSecSuccess else { throw DeviceKeyError.keychain(status) }
        return out as? Data
    }

    public func save(_ data: Data) throws {
        let update = SecItemUpdate(
            query as CFDictionary, [kSecValueData as String: data] as CFDictionary)
        if update == errSecSuccess { return }
        guard update == errSecItemNotFound else { throw DeviceKeyError.keychain(update) }
        var q = query
        q[kSecValueData as String] = data
        q[kSecAttrAccessible as String] = kSecAttrAccessibleWhenUnlockedThisDeviceOnly
        let status = SecItemAdd(q as CFDictionary, nil)
        guard status == errSecSuccess else { throw DeviceKeyError.keychain(status) }
    }

    public func delete() throws {
        let status = SecItemDelete(query as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else { throw DeviceKeyError.keychain(status) }
    }
}
