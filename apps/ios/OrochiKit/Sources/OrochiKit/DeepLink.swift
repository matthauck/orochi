import Foundation

/// An `orochi://` URL, as the daemon's ntfy pushes produce them when a host sets
/// `[notifications] web_base_url = "orochi://<profile-name>"`: `orochi://mac/#/task/01J...`.
/// Also `orochi://open?profile=<name>&route=<urlencoded #/...>`.
public enum DeepLink: Equatable, Sendable {
    /// `orochi://`: just bring the app up.
    case openApp
    /// Open (or switch to) a profile, then go to `route` (a hash route such as `#/task/<id>`)
    /// when there is a valid one; nil means the profile's root.
    case profile(name: String, route: String?)

    public static let scheme = "orochi"

    /// nil when the URL is not an orochi link.
    public static func parse(_ url: URL) -> DeepLink? { parse(url.absoluteString) }

    public static func parse(_ string: String) -> DeepLink? {
        let prefix = scheme + "://"
        guard string.lowercased().hasPrefix(prefix) else { return nil }
        var rest = String(string.dropFirst(prefix.count))
        var fragment: String?
        if let hash = rest.firstIndex(of: "#") {
            fragment = String(rest[hash...])
            rest = String(rest[..<hash])
        }
        var query: String?
        if let q = rest.firstIndex(of: "?") {
            query = String(rest[rest.index(after: q)...])
            rest = String(rest[..<q])
        }
        let authority = rest.split(separator: "/", maxSplits: 1, omittingEmptySubsequences: false)
            .first.map(String.init) ?? ""
        let name = authority.removingPercentEncoding ?? authority
        if name.isEmpty { return .openApp }
        if name.lowercased() == "open" {
            var comps = URLComponents()
            comps.percentEncodedQuery = query
            let items = comps.queryItems ?? []
            guard let profile = items.first(where: { $0.name == "profile" })?.value, !profile.isEmpty else {
                return .openApp
            }
            let route = items.first(where: { $0.name == "route" })?.value
            return .profile(name: profile, route: route.flatMap(safeRoute))
        }
        return .profile(name: name, route: fragment.flatMap(safeRoute))
    }

    /// `route` if it is `#/` followed only by letters, digits and `/ - _ . %`; otherwise nil.
    public static func safeRoute(_ route: String) -> String? {
        guard route.hasPrefix("#/") else { return nil }
        let ok = route.dropFirst().allSatisfy { c in
            c.isASCII && (c.isLetter || c.isNumber || "/-_.%".contains(c))
        }
        return ok ? route : nil
    }
}
