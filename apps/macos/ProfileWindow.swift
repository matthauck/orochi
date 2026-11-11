import Cocoa
import UserNotifications
import WebKit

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
/// One entry of `orochi profile list --json`.
struct Profile {
    let name: String
    let kind: String
    let isDefault: Bool
}

/// Output of a finished CLI process.
struct CLIResult {
    let status: Int32
    let out: String
    let err: String
}

/// Thin wrapper around the `orochi` binary. All calls block: run them off the main thread.
enum CLI {
    private static let lock = NSLock()
    private static var cachedPath: String?

    /// Locate the binary (cached once found).
    static func find() -> String? {
        lock.lock()
        defer { lock.unlock() }
        if let p = cachedPath { return p }
        let home = NSHomeDirectory()
        for p in ["\(home)/.local/bin/orochi", "/opt/homebrew/bin/orochi", "/usr/local/bin/orochi", "\(home)/.cargo/bin/orochi"]
        where FileManager.default.isExecutableFile(atPath: p) {
            cachedPath = p
            return p
        }
        if let r = exec("/bin/zsh", ["-lc", "command -v orochi"]), r.status == 0, r.out.hasPrefix("/") {
            cachedPath = r.out
            return r.out
        }
        return nil
    }

    /// Run an executable and capture trimmed stdout and stderr; nil if it cannot be launched.
    static func exec(_ exe: String, _ args: [String]) -> CLIResult? {
        let p = Process()
        p.executableURL = URL(fileURLWithPath: exe)
        p.arguments = args
        let outPipe = Pipe()
        let errPipe = Pipe()
        p.standardOutput = outPipe
        p.standardError = errPipe
        do { try p.run() } catch { return nil }
        // Drain stderr concurrently so a chatty child cannot fill the pipe and deadlock.
        var errData = Data()
        let group = DispatchGroup()
        group.enter()
        DispatchQueue.global().async {
            errData = errPipe.fileHandleForReading.readDataToEndOfFile()
            group.leave()
        }
        let outData = outPipe.fileHandleForReading.readDataToEndOfFile()
        group.wait()
        p.waitUntilExit()
        let trim = { (d: Data) in String(data: d, encoding: .utf8)?.trimmingCharacters(in: .whitespacesAndNewlines) ?? "" }
        return CLIResult(status: p.terminationStatus, out: trim(outData), err: trim(errData))
    }

    /// Run `orochi <args>`; nil if the binary is missing or cannot be launched.
    static func run(_ args: [String]) -> CLIResult? {
        guard let orochi = find() else { return nil }
        return exec(orochi, args)
    }
}

/// Encode any JSON-compatible value as a JS literal (JSON is valid JS), so strings from the CLI
/// can be embedded in injected scripts without manual escaping.
func jsLiteral(_ obj: Any) -> String {
    guard JSONSerialization.isValidJSONObject(obj),
          let d = try? JSONSerialization.data(withJSONObject: obj, options: [.sortedKeys]),
          let s = String(data: d, encoding: .utf8) else { return "null" }
    return s
}

/// A single string as a quoted JS literal.
func jsString(_ s: String) -> String {
    let arr = jsLiteral([s])
    return String(arr.dropFirst().dropLast())
}

/// What a window needs to load its page: the daemon URL (no token) and the token to inject.
struct Resolved {
    let url: URL
    let token: String?
}

struct ResolveError: Error {
    let message: String
}

/// One window per profile: owns the NSWindow, the WKWebView and its retry/loading state. Windows
/// are hidden, never closed, so the page (and its state) survives Hide Window.
final class ProfileWindow: NSObject, WKNavigationDelegate, WKUIDelegate, WKScriptMessageHandler {
    let name: String
    weak var app: AppDelegate?
    let window: NSWindow
    let webView: WKWebView
    private let userContent = WKUserContentController()
    private(set) var origin: URL?
    private var token: String?
    private var pageTitle = ""
    private var retryTimer: Timer?
    private var loading = false
    private(set) var showingRetry = true

    init(name: String, app: AppDelegate) {
        self.name = name
        self.app = app
        let cfg = WKWebViewConfiguration()
        cfg.websiteDataStore = .default()
        // Per-window content controller: the token and host scripts differ per profile.
        cfg.userContentController = userContent
        webView = WKWebView(frame: .zero, configuration: cfg)
        window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 1200, height: 800),
                          styleMask: [.titled, .closable, .miniaturizable, .resizable],
                          backing: .buffered, defer: false)
        super.init()
        userContent.add(self, name: "notify")
        userContent.add(self, name: "orochiHost")
        installScripts()
        webView.navigationDelegate = self
        webView.uiDelegate = self
        webView.allowsBackForwardNavigationGestures = true
        // Safari > Develop > <this Mac> > Orochi: Web Inspector for profiling the page (JS, layout, style).
        if #available(macOS 13.3, *) { webView.isInspectable = true }

        window.contentView = webView
        window.isReleasedWhenClosed = false
        // "local" keeps the frame saved by the single-window app.
        let autosave = name == "local" ? "OrochiMain" : "OrochiProfile-\(name)"
        if !window.setFrameUsingName(autosave) { window.center() }
        window.setFrameAutosaveName(autosave)
        updateTitle()

        retryTimer = Timer.scheduledTimer(withTimeInterval: 4, repeats: true) { [weak self] _ in
            guard let self = self, self.showingRetry else { return }
            self.load()
        }
    }

    deinit { retryTimer?.invalidate() }

    func show() { window.makeKeyAndOrderFront(nil) }

    /// Page title, suffixed with the profile name unless it is `local`.
    func updateTitle() {
        let base = pageTitle.isEmpty ? "orochi" : pageTitle
        window.title = name == "local" ? base : "\(base) — \(name)"
    }

    // MARK: Injected scripts

    /// (Re)build the document-start scripts: notification shim, `__orochiHost`, and the token
    /// script. Called before every load so a changed token or profile list takes effect.
    func installScripts() {
        userContent.removeAllUserScripts()
        func add(_ src: String) {
            userContent.addUserScript(WKUserScript(source: src, injectionTime: .atDocumentStart, forMainFrameOnly: true))
        }
        add(notificationShim)
        let profiles = (app?.profiles ?? []).map { ["name": $0.name, "kind": $0.kind] }
        add("window.__orochiHost = \(jsLiteral(["app": "macos", "profile": name, "profiles": profiles] as [String: Any]));")
        if let o = origin, let t = token {
            add("if (location.origin === \(jsString(o.absoluteString))) "
                + "try { localStorage.setItem('orochi.token', \(jsString(t))) } catch (e) {}")
        }
    }

    // MARK: URL resolution

    /// Ask the CLI for this profile's URL and token. `legacy` (old CLI without `profile`) uses
    /// `orochi open --print-url`, whose URL carries `?token=`. Blocking: call off the main thread.
    static func resolve(name: String, legacy: Bool) -> Result<Resolved, ResolveError> {
        guard CLI.find() != nil else {
            return .failure(ResolveError(message: "Could not find the orochi CLI."))
        }
        if legacy {
            guard let r = CLI.run(["open", "--print-url"]), r.status == 0, let u = URL(string: r.out) else {
                return .failure(ResolveError(message: "Could not get the daemon URL from `orochi open --print-url`."))
            }
            return .success(split(u))
        }
        guard let r = CLI.run(["profile", "connect", name, "--json"]) else {
            return .failure(ResolveError(message: "Could not run `orochi profile connect \(name)`."))
        }
        guard r.status == 0 else {
            return .failure(ResolveError(message: r.err.isEmpty ? "`orochi profile connect \(name)` failed (exit \(r.status))." : r.err))
        }
        guard let d = r.out.data(using: .utf8),
              let o = (try? JSONSerialization.jsonObject(with: d)) as? [String: Any],
              let s = o["url"] as? String, let u = URL(string: s) else {
            return .failure(ResolveError(message: "Unexpected output from `orochi profile connect \(name) --json`."))
        }
        // Normally the URL has no token; if one is present anyway, never load it into the page.
        var res = split(u)
        if let t = o["token"] as? String, !t.isEmpty { res = Resolved(url: res.url, token: t) }
        return .success(res)
    }

    /// Strip a `token` query item from a URL, returning it separately.
    static func split(_ u: URL) -> Resolved {
        guard var c = URLComponents(url: u, resolvingAgainstBaseURL: false) else { return Resolved(url: u, token: nil) }
        let token = c.queryItems?.first(where: { $0.name == "token" })?.value
        c.queryItems = c.queryItems?.filter { $0.name != "token" }
        if c.queryItems?.isEmpty == true { c.queryItems = nil }
        return Resolved(url: c.url ?? u, token: token)
    }

    /// Resolve, health-check, then load. With `reload` and a live page, reload in place (keeping
    /// the route) after refreshing the scripts, so a rotated token is picked up.
    func load(reload: Bool = false) {
        guard !loading else { return }
        loading = true
        let name = self.name
        let legacy = name == "local" && !(app?.cliProfiles ?? false)
        DispatchQueue.global().async {
            let r = ProfileWindow.resolve(name: name, legacy: legacy)
            DispatchQueue.main.async { self.resolved(r, reload: reload) }
        }
    }

    private func resolved(_ r: Result<Resolved, ResolveError>, reload: Bool) {
        let res: Resolved
        switch r {
        case .failure(let e):
            loading = false
            showRetry(e.message)
            return
        case .success(let v): res = v
        }
        var c = URLComponents(url: res.url, resolvingAgainstBaseURL: false)
        c?.path = ""
        c?.query = nil
        c?.fragment = nil
        guard let origin = c?.url else {
            loading = false
            showRetry("Invalid server URL.")
            return
        }
        self.origin = origin
        var health = URLRequest(url: origin.appendingPathComponent("api/health"))
        health.timeoutInterval = 2
        URLSession.shared.dataTask(with: health) { _, resp, _ in
            DispatchQueue.main.async {
                self.loading = false
                guard (resp as? HTTPURLResponse)?.statusCode == 200 else {
                    self.showRetry("The orochi daemon is not reachable at \(origin.absoluteString).")
                    return
                }
                self.token = res.token
                self.installScripts()
                if reload && !self.showingRetry {
                    self.webView.reload()
                } else {
                    self.showingRetry = false
                    self.webView.load(URLRequest(url: res.url))
                }
            }
        }.resume()
    }

    /// Reload the page, re-resolving the token; from the retry page, retry.
    func reload() { load(reload: true) }

    func showRetry(_ msg: String) {
        showingRetry = true
        let esc = msg.replacingOccurrences(of: "&", with: "&amp;")
            .replacingOccurrences(of: "<", with: "&lt;")
            .replacingOccurrences(of: ">", with: "&gt;")
        let hint = name == "local" ? "Start it with <code>orochi daemon</code>. " : ""
        let html = """
        <body style="font:15px -apple-system;background:#1c1c1e;color:#ddd;display:grid;place-items:center;height:100vh;margin:0">
        <div style="text-align:center;max-width:42em"><h2>orochi — \(name.replacingOccurrences(of: "<", with: "&lt;"))</h2><p style="white-space:pre-wrap">\(esc)</p><p>\(hint)Retrying every few seconds.</p></div></body>
        """
        webView.loadHTMLString(html, baseURL: URL(string: "about:blank"))
    }

    func webView(_ w: WKWebView, didFailProvisionalNavigation nav: WKNavigation!, withError e: Error) {
        if (e as NSError).code == NSURLErrorCancelled { return }
        showRetry("Failed to load: \(e.localizedDescription)")
    }

    func webView(_ w: WKWebView, didFinish nav: WKNavigation!) {
        if !showingRetry, let t = w.title, !t.isEmpty {
            pageTitle = t
            updateTitle()
        }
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

    // MARK: Script messages

    func permissionString(_ s: UNAuthorizationStatus) -> String {
        switch s {
        case .authorized, .provisional: return "granted"
        case .denied: return "denied"
        default: return "default"
        }
    }

    func pushPermission(_ s: UNAuthorizationStatus, resolve: Bool) {
        let p = jsString(permissionString(s))
        let js = resolve ? "window.__orochiPermResolve && window.__orochiPermResolve(\(p))"
                         : "window.__orochiSetPermission(\(p))"
        DispatchQueue.main.async { self.webView.evaluateJavaScript(js, completionHandler: nil) }
    }

    func userContentController(_ uc: WKUserContentController, didReceive m: WKScriptMessage) {
        guard let d = m.body as? [String: Any], let type = d["type"] as? String else { return }
        if m.name == "orochiHost" {
            // Only the daemon's own page may drive the host.
            guard m.frameInfo.isMainFrame, isInternal(m.frameInfo.request.url) else { return }
            switch type {
            case "openProfile":
                if let n = d["name"] as? String { app?.openProfile(n) }
            case "editProfiles":
                app?.editProfiles()
            default: break
            }
            return
        }
        guard m.name == "notify" else { return }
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
            c.userInfo = ["tag": tag, "route": d["route"] as? String ?? "", "profile": name]
            app?.tagOwners[tag] = name
            center.add(UNNotificationRequest(identifier: tag, content: c, trigger: nil))
        case "close":
            if let tag = d["tag"] as? String {
                app?.tagOwners[tag] = nil
                center.removeDeliveredNotifications(withIdentifiers: [tag])
                center.removePendingNotificationRequests(withIdentifiers: [tag])
            }
        default: break
        }
    }

    /// A native notification from this window's page was clicked.
    func notificationClicked(tag: String, route: String) {
        show()
        // Fire the instance's onclick (which navigates); fall back to the route if the page was reloaded.
        let js = "(function(){ var n = window.__orochiNotifyClick; if (n) n(\(jsString(tag)));"
            + " var r = \(jsString(route)); if (r.indexOf('#/') === 0 && !location.hash) location.hash = r; })()"
        webView.evaluateJavaScript(js, completionHandler: nil)
    }
}
