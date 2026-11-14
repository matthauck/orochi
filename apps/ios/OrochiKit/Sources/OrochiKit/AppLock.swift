import Foundation

/// How long the app may stay in the background before it asks for Face ID again. There is no
/// "off": a fresh launch always locks.
public enum AppLockTimeout: String, CaseIterable, Sendable, Identifiable {
    case immediately
    case oneMinute
    case fiveMinutes
    case fifteenMinutes

    public static let `default`: AppLockTimeout = .fiveMinutes

    public var id: String { rawValue }

    public var title: String {
        switch self {
        case .immediately: "Immediately"
        case .oneMinute: "After 1 minute"
        case .fiveMinutes: "After 5 minutes"
        case .fifteenMinutes: "After 15 minutes"
        }
    }

    /// Seconds away that trigger a lock.
    public var seconds: TimeInterval {
        switch self {
        case .immediately: 0
        case .oneMinute: 60
        case .fiveMinutes: 300
        case .fifteenMinutes: 900
        }
    }

    /// The stored raw value, or the default for a missing or unknown one (including "off" from
    /// an older build).
    public init(stored: String?) {
        self = stored.flatMap(AppLockTimeout.init(rawValue:)) ?? .default
    }
}

public enum AppLockPolicy {
    /// Whether the app should lock when it returns to the foreground.
    ///
    /// - `backgroundedAt`: when it went to the background; nil if it did not.
    /// - `now`: the current time (inject a clock in tests).
    /// A clock that moved backwards (now before backgroundedAt) locks, since the time away is unknown.
    public static func shouldLock(backgroundedAt: Date?, now: Date, timeout: AppLockTimeout) -> Bool {
        guard let backgroundedAt else { return false }
        let away = now.timeIntervalSince(backgroundedAt)
        if away < 0 { return true }
        return away >= timeout.seconds
    }
}
