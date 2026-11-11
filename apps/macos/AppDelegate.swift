import Cocoa
import UserNotifications
import WebKit

let serverURLKey = "serverURL"

/// Shim for the Web Notification API, backed by native notifications. The web app assigns
/// `onclick` on the instance; native calls `window.__orochiNotifyClick(tag)` when it is clicked.
let notificationShim = """
(function () {
  if (window.__orochiNotifyInstalled) return;
  window.__orochiNotifyInstalled = true;
  var live = {};
  var perm = 'default';
  var post = function (m) { window.webkit.messageHandlers.notify.postMessage(m); };
  window.__orochiSetPermission = function (p) { perm = p; };
  window.__orochiNotifyClick = function (tag) {
    var n = live[tag];
    if (n && typeof n.onclick === 'function') n.onclick({ target: n });
  };
  function N(title, opts) {
    opts = opts || {};
    this.title = String(title);
    this.body = opts.body || '';
    this.tag = opts.tag || ('orochi-' + Date.now() + '-' + Math.random());
    this.onclick = null;
    live[this.tag] = this;
    post({ type: 'show', title: this.title, body: this.body, tag: this.tag,
           route: (opts.data && opts.data.route) || '' });
  }
  N.prototype.close = function () {
    delete live[this.tag];
    post({ type: 'close', tag: this.tag });
  };
  N.prototype.addEventListener = function (t, f) { if (t === 'click') this.onclick = f; };
  Object.defineProperty(N, 'permission', { get: function () { return perm; } });
  N.requestPermission = function (cb) {
    return new Promise(function (resolve) {
      window.__orochiPermResolve = function (p) { perm = p; if (cb) cb(p); resolve(p); };
      post({ type: 'request' });
    });
  };
  window.Notification = N;
  post({ type: 'status' });
})();
"""

final class AppDelegate: NSObject, NSApplicationDelegate, WKNavigationDelegate, WKUIDelegate,
    WKScriptMessageHandler, UNUserNotificationCenterDelegate
{
    var window: NSWindow!
    var webView: WKWebView!
    var origin: URL?
    var retryTimer: Timer?
    var loading = false

    func applicationDidFinishLaunching(_ n: Notification) {
        // Messages to agents are code-ish: no automatic spelling correction ("w/" -> "with/"),
        // smart quotes or smart dashes by default. Registered defaults only, so toggling them in
        // Edit > Spelling and Substitutions sticks. Spell-check underlines and the user's own text
        // replacements stay on.
        UserDefaults.standard.register(defaults: [
            "WebAutomaticSpellingCorrectionEnabled": false,
            "WebAutomaticQuoteSubstitutionEnabled": false,
            "WebAutomaticDashSubstitutionEnabled": false,
        ])
        let cfg = WKWebViewConfiguration()
        cfg.websiteDataStore = .default()
        let uc = WKUserContentController()
        uc.add(self, name: "notify")
        uc.addUserScript(WKUserScript(source: notificationShim, injectionTime: .atDocumentStart, forMainFrameOnly: true))
        cfg.userContentController = uc
        webView = WKWebView(frame: .zero, configuration: cfg)
        webView.navigationDelegate = self
        webView.uiDelegate = self
        webView.allowsBackForwardNavigationGestures = true
        // Safari > Develop > <this Mac> > Orochi: Web Inspector for profiling the page (JS, layout, style).
        if #available(macOS 13.3, *) { webView.isInspectable = true }

        window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 1200, height: 800),
                          styleMask: [.titled, .closable, .miniaturizable, .resizable],
                          backing: .buffered, defer: false)
        window.title = "orochi"
        window.contentView = webView
        window.isReleasedWhenClosed = false
        if !window.setFrameUsingName("OrochiMain") { window.center() }
        window.setFrameAutosaveName("OrochiMain")
        window.makeKeyAndOrderFront(nil)

        buildMenu()
        UNUserNotificationCenter.current().delegate = self
        load()
        retryTimer = Timer.scheduledTimer(withTimeInterval: 4, repeats: true) { [weak self] _ in
            guard let self = self, self.showingRetry else { return }
            self.load()
        }
        NSApp.activate(ignoringOtherApps: true)
    }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        window.makeKeyAndOrderFront(nil)
        return true
    }

    // MARK: URL resolution

    func findOrochi() -> String? {
        let home = NSHomeDirectory()
        for p in ["\(home)/.local/bin/orochi", "/opt/homebrew/bin/orochi", "/usr/local/bin/orochi", "\(home)/.cargo/bin/orochi"]
        where FileManager.default.isExecutableFile(atPath: p) { return p }
        if let out = run("/bin/zsh", ["-lc", "command -v orochi"]), out.hasPrefix("/") { return out }
        return nil
    }

    func run(_ exe: String, _ args: [String]) -> String? {
        let p = Process()
        p.executableURL = URL(fileURLWithPath: exe)
        p.arguments = args
        let pipe = Pipe()
        p.standardOutput = pipe
        p.standardError = Pipe()
        do { try p.run() } catch { return nil }
        let data = pipe.fileHandleForReading.readDataToEndOfFile()
        p.waitUntilExit()
        guard p.terminationStatus == 0 else { return nil }
        return String(data: data, encoding: .utf8)?.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    func resolveURL() -> URL? {
        if let s = UserDefaults.standard.string(forKey: serverURLKey), !s.isEmpty, let u = URL(string: s) { return u }
        if let orochi = findOrochi(), let s = run(orochi, ["open", "--print-url"]), let u = URL(string: s) { return u }
        return nil
    }

    var showingRetry = true

    func load() {
        guard !loading else { return }
        loading = true
        DispatchQueue.global().async {
            let url = self.resolveURL()
            DispatchQueue.main.async {
                guard let url = url else {
                    self.loading = false
                    self.showRetry("Could not find the orochi CLI or a server URL.")
                    return
                }
                var c = URLComponents(url: url, resolvingAgainstBaseURL: false)
                c?.path = ""
                c?.query = nil
                c?.fragment = nil
                guard let origin = c?.url else {
                    self.loading = false
                    self.showRetry("Invalid server URL.")
                    return
                }
                self.origin = origin
                var health = URLRequest(url: origin.appendingPathComponent("api/health"))
                health.timeoutInterval = 2
                URLSession.shared.dataTask(with: health) { _, resp, _ in
                    DispatchQueue.main.async {
                        self.loading = false
                        if (resp as? HTTPURLResponse)?.statusCode == 200 {
                            self.showingRetry = false
                            self.webView.load(URLRequest(url: url))
                        } else {
                            self.showRetry("The orochi daemon is not reachable at \(origin.absoluteString).")
                        }
                    }
                }.resume()
            }
        }
    }

    func showRetry(_ msg: String) {
        showingRetry = true
        let html = """
        <body style="font:15px -apple-system;background:#1c1c1e;color:#ddd;display:grid;place-items:center;height:100vh;margin:0">
        <div style="text-align:center"><h2>orochi</h2><p>\(msg)</p><p>Start it with <code>orochi daemon</code>. Retrying every few seconds.</p></div></body>
        """
        webView.loadHTMLString(html, baseURL: URL(string: "about:blank"))
    }

    func webView(_ w: WKWebView, didFailProvisionalNavigation nav: WKNavigation!, withError e: Error) {
        if (e as NSError).code == NSURLErrorCancelled { return }
        showRetry("Failed to load: \(e.localizedDescription)")
    }

    func webView(_ w: WKWebView, didFinish nav: WKNavigation!) {
        if let t = w.title, !t.isEmpty { window.title = t }
    }

    // MARK: Links

    func isInternal(_ url: URL?) -> Bool {
        guard let url = url, let o = origin else { return false }
        return url.scheme == o.scheme && url.host == o.host && url.port == o.port
    }

    func webView(_ w: WKWebView, decidePolicyFor action: WKNavigationAction,
                 decisionHandler: @escaping (WKNavigationActionPolicy) -> Void) {
        let url = action.request.url
        let scheme = url?.scheme ?? ""
        if url == nil || ["about", "blob", "data"].contains(scheme) || isInternal(url) {
            decisionHandler(.allow)
            return
        }
        if let url = url { openExternal(url) }
        decisionHandler(.cancel)
    }

    /// Open a link that leaves the app. Web and mail links open directly; anything else a page
    /// can link to (`file://`, other apps' schemes) asks first, showing the full URL, because
    /// PR text and transcripts are written by other people. Script-like schemes never open.
    func openExternal(_ url: URL) {
        let scheme = (url.scheme ?? "").lowercased()
        if ["http", "https", "mailto"].contains(scheme) {
            NSWorkspace.shared.open(url)
            return
        }
        if scheme.isEmpty || ["javascript", "data", "blob", "about", "vbscript"].contains(scheme) {
            return
        }
        let a = NSAlert()
        a.alertStyle = .warning
        a.messageText = scheme == "file" ? "Open this file?" : "Open this \(scheme): link?"
        a.informativeText = "\(scheme == "file" ? url.path : url.absoluteString)\n\nThe link is not a web page. Only open it if you expected it; links can come from other people's PR text."
        a.addButton(withTitle: "Open")
        a.addButton(withTitle: "Cancel")
        if a.runModal() == .alertFirstButtonReturn {
            NSWorkspace.shared.open(url)
        }
    }

    func webView(_ w: WKWebView, createWebViewWith c: WKWebViewConfiguration, for action: WKNavigationAction,
                 windowFeatures: WKWindowFeatures) -> WKWebView? {
        if let url = action.request.url {
            if isInternal(url) { w.load(URLRequest(url: url)) } else { openExternal(url) }
        }
        return nil
    }

    func webView(_ w: WKWebView, runJavaScriptConfirmPanelWithMessage m: String, initiatedByFrame f: WKFrameInfo,
                 completionHandler: @escaping (Bool) -> Void) {
        let a = NSAlert()
        a.messageText = m
        a.addButton(withTitle: "OK")
        a.addButton(withTitle: "Cancel")
        completionHandler(a.runModal() == .alertFirstButtonReturn)
    }

    func webView(_ w: WKWebView, runJavaScriptAlertPanelWithMessage m: String, initiatedByFrame f: WKFrameInfo,
                 completionHandler: @escaping () -> Void) {
        let a = NSAlert()
        a.messageText = m
        a.runModal()
        completionHandler()
    }

    // MARK: Notifications

    func permissionString(_ s: UNAuthorizationStatus) -> String {
        switch s {
        case .authorized, .provisional: return "granted"
        case .denied: return "denied"
        default: return "default"
        }
    }

    func pushPermission(_ s: UNAuthorizationStatus, resolve: Bool) {
        let p = permissionString(s)
        let js = resolve ? "window.__orochiPermResolve && window.__orochiPermResolve('\(p)')"
                         : "window.__orochiSetPermission('\(p)')"
        DispatchQueue.main.async { self.webView.evaluateJavaScript(js, completionHandler: nil) }
    }

    func userContentController(_ uc: WKUserContentController, didReceive m: WKScriptMessage) {
        guard m.name == "notify", let d = m.body as? [String: Any], let type = d["type"] as? String else { return }
        let center = UNUserNotificationCenter.current()
        switch type {
        case "status":
            center.getNotificationSettings { s in self.pushPermission(s.authorizationStatus, resolve: false) }
        case "request":
            center.requestAuthorization(options: [.alert, .sound]) { _, _ in
                center.getNotificationSettings { s in self.pushPermission(s.authorizationStatus, resolve: true) }
            }
        case "show":
            let c = UNMutableNotificationContent()
            c.title = d["title"] as? String ?? ""
            c.body = d["body"] as? String ?? ""
            c.sound = .default
            let tag = d["tag"] as? String ?? UUID().uuidString
            c.userInfo = ["tag": tag, "route": d["route"] as? String ?? ""]
            center.add(UNNotificationRequest(identifier: tag, content: c, trigger: nil))
        case "close":
            if let tag = d["tag"] as? String {
                center.removeDeliveredNotifications(withIdentifiers: [tag])
                center.removePendingNotificationRequests(withIdentifiers: [tag])
            }
        default: break
        }
    }

    func userNotificationCenter(_ c: UNUserNotificationCenter, willPresent n: UNNotification,
                                withCompletionHandler h: @escaping (UNNotificationPresentationOptions) -> Void) {
        h([.banner, .sound])
    }

    func userNotificationCenter(_ c: UNUserNotificationCenter, didReceive r: UNNotificationResponse,
                                withCompletionHandler h: @escaping () -> Void) {
        let info = r.notification.request.content.userInfo
        let tag = info["tag"] as? String ?? ""
        let route = info["route"] as? String ?? ""
        DispatchQueue.main.async {
            NSApp.activate(ignoringOtherApps: true)
            self.window.makeKeyAndOrderFront(nil)
            let esc = { (s: String) in s.replacingOccurrences(of: "\\", with: "\\\\").replacingOccurrences(of: "'", with: "\\'") }
            // Fire the instance's onclick (which navigates); fall back to the route if the page was reloaded.
            let js = "(function(){ var n = window.__orochiNotifyClick; if (n) n('\(esc(tag))');"
                + " if ('\(esc(route))'.indexOf('#/') === 0 && !location.hash) location.hash = '\(esc(route))'; })()"
            self.webView.evaluateJavaScript(js, completionHandler: nil)
        }
        h()
    }

    // MARK: Menu

    @objc func reload() {
        if showingRetry { load() } else { webView.reload() }
    }
    @objc func goBack() { webView.goBack() }
    @objc func goForward() { webView.goForward() }
    @objc func hideWindow() { window.orderOut(nil) }

    @objc func setServerURL() {
        let a = NSAlert()
        a.messageText = "Server URL"
        a.informativeText = "Full URL of a remote orochi daemon, including ?token=... Leave empty to use the local daemon via `orochi open --print-url`."
        let f = NSTextField(frame: NSRect(x: 0, y: 0, width: 380, height: 24))
        f.stringValue = UserDefaults.standard.string(forKey: serverURLKey) ?? ""
        a.accessoryView = f
        a.addButton(withTitle: "Save")
        a.addButton(withTitle: "Cancel")
        guard a.runModal() == .alertFirstButtonReturn else { return }
        let v = f.stringValue.trimmingCharacters(in: .whitespaces)
        if v.isEmpty {
            UserDefaults.standard.removeObject(forKey: serverURLKey)
        } else {
            UserDefaults.standard.set(v, forKey: serverURLKey)
        }
        load()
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
            item("Server URL…", #selector(setServerURL), ","),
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
        NSApp.mainMenu = main
    }
}
