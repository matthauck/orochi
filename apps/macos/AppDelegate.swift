import Cocoa
import UserNotifications

/// App-level state: the profile list, one `ProfileWindow` per opened profile, the menus and
/// notification clicks. Page/window logic lives in ProfileWindow.swift.
final class AppDelegate: NSObject, NSApplicationDelegate, NSMenuDelegate, UNUserNotificationCenterDelegate {
    /// Last known profile list (from `orochi profile list --json`).
    var profiles: [Profile] = [Profile(name: "local", kind: "local", isDefault: false)]
    /// False while the CLI has no `profile` command: `local` then uses `orochi open --print-url`.
    var cliProfiles = false
    /// Windows by profile name, created on first open and kept (hidden) afterwards.
    var windows: [String: ProfileWindow] = [:]
    /// Notification tag -> profile name of the page that created it.
    var tagOwners: [String: String] = [:]
    private var refreshing = false
    /// Completions waiting for the refresh that is already running.
    private var refreshWaiters: [() -> Void] = []
    private var windowMenu: NSMenu?
    /// The user's Ghostty font for the Terminal tab (`GhosttyFont`), read with the profiles.
    var terminalFont: [String: Any]?
    /// Number of fixed items at the top of the Window menu; profile items follow.
    private let fixedWindowItems = 2

    func applicationDidFinishLaunching(_ n: Notification) {
        // Messages to agents are code-ish: no automatic spelling correction ("w/" -> "with/"),
        // smart quotes or smart dashes by default. Registered defaults only, so toggling them in
        // Edit > Spelling and Substitutions sticks. Spell-check underlines and the user's own text
        // replacements stay on.
        // Holding a key repeats it (as in a terminal: the Terminal tab is an editable element, so
        // press-and-hold would open the accent picker and send no repeats). Accents stay on Option.
        UserDefaults.standard.register(defaults: [
            "WebAutomaticSpellingCorrectionEnabled": false,
            "WebAutomaticQuoteSubstitutionEnabled": false,
            "WebAutomaticDashSubstitutionEnabled": false,
            "ApplePressAndHoldEnabled": false,
        ])
        buildMenu()
        UNUserNotificationCenter.current().delegate = self
        // Remember the profile whose window was used last, so a relaunch reopens it.
        NotificationCenter.default.addObserver(
            forName: NSWindow.didBecomeKeyNotification, object: nil, queue: .main
        ) { [weak self] n in
            guard let self = self, let w = n.object as? NSWindow,
                  let name = self.windows.first(where: { $0.value.window === w })?.key else { return }
            self.lastProfileName = name
        }
        refreshProfiles { [weak self] in
            self?.openProfile(self?.launchProfileName ?? "local")
        }
        NSApp.activate(ignoringOtherApps: true)
    }

    func applicationDidBecomeActive(_ n: Notification) { refreshProfiles() }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        if let w = windows.values.first(where: { $0.window.isVisible }) {
            w.show()
        } else {
            openProfile(launchProfileName)
        }
        return true
    }

    // MARK: Profiles

    private static let lastProfileKey = "lastProfile"

    /// The profile whose window was last focused (UserDefaults), kept across launches.
    var lastProfileName: String? {
        get { UserDefaults.standard.string(forKey: Self.lastProfileKey) }
        set { UserDefaults.standard.set(newValue, forKey: Self.lastProfileKey) }
    }

    /// The profile to open at launch (and on a Dock click with no window): the last one used if it
    /// still exists, else the default.
    var launchProfileName: String {
        if let last = lastProfileName, profiles.contains(where: { $0.name == last }) { return last }
        return defaultProfileName
    }

    /// The profile marked default, else `local`, else the first one.
    var defaultProfileName: String {
        if let p = profiles.first(where: { $0.isDefault }) { return p.name }
        if profiles.contains(where: { $0.name == "local" }) { return "local" }
        return profiles.first?.name ?? "local"
    }

    func parseProfiles(_ s: String) -> [Profile]? {
        guard let d = s.data(using: .utf8),
              let arr = (try? JSONSerialization.jsonObject(with: d)) as? [[String: Any]] else { return nil }
        let ps = arr.compactMap { o -> Profile? in
            guard let n = o["name"] as? String, !n.isEmpty else { return nil }
            return Profile(name: n, kind: o["kind"] as? String ?? "local", isDefault: o["default"] as? Bool ?? false)
        }
        return ps.isEmpty ? nil : ps
    }

    /// Re-run `orochi profile list --json`. On failure (old CLI) fall back to a single `local`
    /// profile, unless an earlier call succeeded, in which case keep that list.
    func refreshProfiles(_ done: (() -> Void)? = nil) {
        // A refresh already in flight: wait for its result instead of answering with the
        // placeholder list (which would make launch pick `local` before the real list arrives).
        if refreshing {
            if let done = done { refreshWaiters.append(done) }
            return
        }
        refreshing = true
        DispatchQueue.global().async {
            let r = CLI.run(["profile", "list", "--json"])
            let list = (r?.status == 0) ? r.flatMap { self.parseProfiles($0.out) } : nil
            // Re-read with the profiles (launch, activation), so a changed Ghostty font shows at
            // the next load like a changed profile list.
            let font = GhosttyFont.read()
            DispatchQueue.main.async {
                self.refreshing = false
                self.terminalFont = font
                if let list = list {
                    self.profiles = list
                    self.cliProfiles = true
                } else if !self.cliProfiles {
                    self.profiles = [Profile(name: "local", kind: "local", isDefault: false)]
                }
                // Open windows pick up the new list on their next load.
                self.windows.values.forEach { $0.installScripts() }
                self.rebuildWindowMenu()
                let waiters = self.refreshWaiters
                self.refreshWaiters = []
                done?()
                waiters.forEach { $0() }
            }
        }
    }

    /// Focus the window for a profile, creating (and loading) it if needed.
    func openProfile(_ name: String) {
        // Opening a profile (menu, switcher, notification) makes it the one to reopen next launch.
        lastProfileName = name
        if let w = windows[name] {
            w.show()
        } else {
            let w = ProfileWindow(name: name, app: self)
            windows[name] = w
            w.show()
            w.load()
        }
        rebuildWindowMenu()
    }

    /// Open the profiles file (from `orochi profile path`) in an editor (see `editFile`).
    func editProfiles() {
        editFileFromCLI(["profile", "path"], what: "the profiles file")
    }

    /// Open this machine's config.toml (from `orochi config path`) in an editor (see
    /// `editFile`); once a terminal editor exits, the local daemon reloads it.
    func editConfig() {
        editFileFromCLI(["config", "path"], what: "the config file", reload: true)
    }

    /// Ask the CLI for a file's path (`args`), then open it with `editFile`.
    private func editFileFromCLI(_ args: [String], what: String, reload: Bool = false) {
        DispatchQueue.global().async {
            let r = CLI.run(args)
            guard let r = r, r.status == 0, r.out.hasPrefix("/") else {
                DispatchQueue.main.async {
                    let a = NSAlert()
                    a.messageText = "Could not find \(what)"
                    a.informativeText = (r?.err.isEmpty == false ? r?.err : nil)
                        ?? "`orochi \(args.joined(separator: " "))` failed. Is the orochi CLI up to date?"
                    a.runModal()
                }
                return
            }
            let after = reload ? CLI.find().map { "\(shellQuote($0)) --profile local config reload" } : nil
            self.editFile(r.out, after: after)
        }
    }

    /// Open `path` in `$EDITOR` (as the user's login shell sets it) in a new terminal window:
    /// Ghostty when installed, else Terminal. `after`, a shell command, runs once the editor
    /// exits; the window stays open when it fails or prints more than one line. Without
    /// `$EDITOR`, the file opens in its default app. Blocks: call it off the main thread.
    func editFile(_ path: String, after: String? = nil) {
        let env = CLI.shellEnv(["EDITOR", "PATH"])
        guard let editor = env["EDITOR"] else {
            DispatchQueue.main.async { NSWorkspace.shared.open(URL(fileURLWithPath: path)) }
            return
        }
        let pause = "printf '\\nPress return to close. '; read -r _"
        var lines = [
            "#!/bin/sh",
            "rm -f -- \"$0\"",
            env["PATH"].map { "export PATH=\(shellQuote($0))" } ?? "",
            // $EDITOR is a command line of its own (`code -w`, `nvim -p`): not quoted.
            "\(editor) \(shellQuote(path)) || { \(pause); exit 1; }",
        ]
        if let after = after {
            lines += [
                "out=$(\(after) 2>&1); st=$?",
                "printf '%s\\n' \"$out\"",
                "if [ $st -ne 0 ] || [ $(printf '%s\\n' \"$out\" | wc -l) -gt 1 ]; then \(pause); fi",
            ]
        }
        let script = URL(fileURLWithPath: NSTemporaryDirectory())
            .appendingPathComponent("orochi-edit-\(UUID().uuidString).command")
        do {
            try (lines.joined(separator: "\n") + "\n").write(to: script, atomically: true, encoding: .utf8)
            try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: script.path)
        } catch {
            DispatchQueue.main.async { NSWorkspace.shared.open(URL(fileURLWithPath: path)) }
            return
        }
        DispatchQueue.main.async {
            let ws = NSWorkspace.shared
            let cfg = NSWorkspace.OpenConfiguration()
            if let ghostty = ws.urlForApplication(withBundleIdentifier: "com.mitchellh.ghostty") {
                // A new instance that runs the script in its one window and quits with it.
                cfg.createsNewApplicationInstance = true
                cfg.arguments = ["--quit-after-last-window-closed=true", "-e", script.path]
                ws.openApplication(at: ghostty, configuration: cfg)
            } else if let terminal = ws.urlForApplication(withBundleIdentifier: "com.apple.Terminal") {
                ws.open([script], withApplicationAt: terminal, configuration: cfg)
            } else {
                ws.open(URL(fileURLWithPath: path))
            }
        }
    }

    /// The profile window that is key, if any.
    func keyWindow() -> ProfileWindow? {
        windows.values.first { $0.window === NSApp.keyWindow }
    }

    // MARK: Notifications

    func userNotificationCenter(_ c: UNUserNotificationCenter, willPresent n: UNNotification,
                                withCompletionHandler h: @escaping (UNNotificationPresentationOptions) -> Void) {
        // Present natively even while another profile's window is key; the click routes to
        // the profile that created it.
        h([.banner, .sound])
    }

    func userNotificationCenter(_ c: UNUserNotificationCenter, didReceive r: UNNotificationResponse,
                                withCompletionHandler h: @escaping () -> Void) {
        let info = r.notification.request.content.userInfo
        let tag = info["tag"] as? String ?? ""
        let route = info["route"] as? String ?? ""
        DispatchQueue.main.async {
            NSApp.activate(ignoringOtherApps: true)
            // The window whose page created it (the tag map, else the profile saved in the
            // notification, which survives an app restart).
            let profile = self.tagOwners[tag] ?? info["profile"] as? String ?? self.defaultProfileName
            self.tagOwners[tag] = nil
            self.openProfile(profile)
            self.windows[profile]?.notificationClicked(tag: tag, route: route)
        }
        h()
    }

    // MARK: Menu

    @objc func reload() { keyWindow()?.reload() }
    @objc func goBack() { keyWindow()?.webView.goBack() }
    @objc func goForward() { keyWindow()?.webView.goForward() }
    @objc func hideWindow() { NSApp.keyWindow?.orderOut(nil) }
    @objc func editProfilesAction() { editProfiles() }
    @objc func editConfigAction() { editConfig() }

    @objc func openProfileItem(_ sender: NSMenuItem) {
        if let n = sender.representedObject as? String { openProfile(n) }
    }

    func menuNeedsUpdate(_ menu: NSMenu) {
        guard menu === windowMenu else { return }
        rebuildWindowMenu()
        refreshProfiles()
    }

    /// Replace the profile items below the fixed Window menu items: one per profile, Cmd-1..9,
    /// checkmarked when that profile has a window.
    func rebuildWindowMenu() {
        guard let m = windowMenu else { return }
        while m.numberOfItems > fixedWindowItems { m.removeItem(at: m.numberOfItems - 1) }
        guard !profiles.isEmpty else { return }
        m.addItem(.separator())
        for (i, p) in profiles.enumerated() {
            let title = p.kind == "ssh" ? "\(p.name) (ssh)" : p.name
            let it = item(title, #selector(openProfileItem(_:)), i < 9 ? String(i + 1) : "")
            it.representedObject = p.name
            it.state = windows[p.name] != nil ? .on : .off
            m.addItem(it)
        }
    }

    func item(_ title: String, _ sel: Selector?, _ key: String = "",
              _ mods: NSEvent.ModifierFlags = .command) -> NSMenuItem {
        let i = NSMenuItem(title: title, action: sel, keyEquivalent: key)
        i.keyEquivalentModifierMask = mods
        return i
    }

    /// Standard text-checking toggles; WKWebView answers them (and shows their checkmarks).
    func spellingMenu() -> NSMenuItem {
        let top = NSMenuItem(title: "Spelling and Substitutions", action: nil, keyEquivalent: "")
        let m = NSMenu(title: "Spelling and Substitutions")
        for (title, sel) in [
            ("Check Spelling While Typing", "toggleContinuousSpellChecking:"),
            ("Correct Spelling Automatically", "toggleAutomaticSpellingCorrection:"),
            ("Smart Quotes", "toggleAutomaticQuoteSubstitution:"),
            ("Smart Dashes", "toggleAutomaticDashSubstitution:"),
            ("Text Replacement", "toggleAutomaticTextReplacement:"),
        ] {
            m.addItem(NSMenuItem(title: title, action: Selector((sel)), keyEquivalent: ""))
        }
        top.submenu = m
        return top
    }

    func buildMenu() {
        let main = NSMenu()
        func add(_ title: String, _ items: [NSMenuItem]) {
            let top = NSMenuItem()
            main.addItem(top)
            let m = NSMenu(title: title)
            top.submenu = m
            items.forEach { m.addItem($0) }
        }
        // Only cmd-based equivalents, so plain keys and ctrl-* reach the web app.
        add("orochi", [
            item("About Orochi", #selector(NSApplication.orderFrontStandardAboutPanel(_:))),
            .separator(),
            item("Edit Profiles…", #selector(editProfilesAction), ","),
            item("Edit Config…", #selector(editConfigAction), ""),
            .separator(),
            item("Hide Orochi", #selector(NSApplication.hide(_:)), "h"),
            .separator(),
            item("Quit Orochi", #selector(NSApplication.terminate(_:)), "q"),
        ])
        add("Edit", [
            item("Undo", Selector(("undo:")), "z"),
            item("Redo", Selector(("redo:")), "z", [.command, .shift]),
            .separator(),
            item("Cut", #selector(NSText.cut(_:)), "x"),
            item("Copy", #selector(NSText.copy(_:)), "c"),
            item("Paste", #selector(NSText.paste(_:)), "v"),
            item("Select All", #selector(NSText.selectAll(_:)), "a"),
            .separator(),
            spellingMenu(),
        ])
        add("View", [
            item("Reload", #selector(reload), "r"),
            item("Back", #selector(goBack), "["),
            item("Forward", #selector(goForward), "]"),
        ])
        add("Window", [
            item("Minimize", #selector(NSWindow.miniaturize(_:)), "m"),
            item("Hide Window", #selector(hideWindow), "w"),
        ])
        windowMenu = main.items.last?.submenu
        windowMenu?.delegate = self
        rebuildWindowMenu()
        NSApp.mainMenu = main
    }
}

/// `s` as one single-quoted POSIX shell word.
func shellQuote(_ s: String) -> String {
    "'" + s.replacingOccurrences(of: "'", with: "'\\''") + "'"
}
