import AppKit

/// The font the user set in Ghostty, for the Terminal tab (`__orochiHost.terminal`,
/// docs/remote.md). Read on the machine the app runs on, which is where the terminal is used,
/// whichever daemon the window shows. Only the font: colors stay orochi's.
enum GhosttyFont {
    /// `{fontFamily: [String], fontSize: Double}` with what is set (either may be missing), or nil
    /// when Ghostty is not installed or sets no font. Blocking: run it off the main thread.
    static func read() -> [String: Any]? {
        guard let app = NSWorkspace.shared.urlForApplication(withBundleIdentifier: "com.mitchellh.ghostty") else {
            return nil
        }
        let exe = app.appendingPathComponent("Contents/MacOS/ghostty").path
        // Without flags, `+show-config` prints only what differs from Ghostty's defaults, with
        // config files and includes resolved: a default font (Ghostty's built-in one, which the
        // web view does not have) leaves the Terminal tab on orochi's.
        guard FileManager.default.isExecutableFile(atPath: exe),
              let r = CLI.exec(exe, ["+show-config"]), r.status == 0 else { return nil }
        return parse(r.out)
    }

    /// Pick `font-family` (repeatable: fallbacks in order; an empty value clears the list) and
    /// `font-size` out of `+show-config` output.
    static func parse(_ text: String) -> [String: Any]? {
        var families: [String] = []
        var size: Double?
        for line in text.split(separator: "\n") {
            let kv = line.split(separator: "=", maxSplits: 1)
            guard kv.count == 2 else { continue }
            let key = kv[0].trimmingCharacters(in: .whitespaces)
            var val = kv[1].trimmingCharacters(in: .whitespaces)
            if val.count >= 2, val.hasPrefix("\""), val.hasSuffix("\"") { val = String(val.dropFirst().dropLast()) }
            switch key {
            case "font-family":
                if val.isEmpty { families = [] } else if !families.contains(val) { families.append(val) }
            case "font-size":
                size = Double(val)
            default:
                break
            }
        }
        var out: [String: Any] = [:]
        if !families.isEmpty { out["fontFamily"] = families }
        if let s = size, s > 0 { out["fontSize"] = s }
        return out.isEmpty ? nil : out
    }
}
