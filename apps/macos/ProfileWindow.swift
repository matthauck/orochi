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

    private static var shellAgent: String??

    /// The ssh agent socket of the user's interactive shell. Apps started from the Dock get
    /// launchd's default agent, not one set up in a shell profile (gpg-agent, 1Password, ...),
    /// so tunnels started by the app would log in without the user's keys. Cached; nil if the
    /// shell sets none or it does not exist.
    static func shellSSHAuthSock() -> String? {
        lock.lock()
        if let cached = shellAgent { lock.unlock(); return cached }
        lock.unlock()
        var found: String?
        if let sock = shellEnv(["SSH_AUTH_SOCK"])["SSH_AUTH_SOCK"],
           !sock.isEmpty, FileManager.default.fileExists(atPath: sock) { found = sock }
        lock.lock()
        shellAgent = .some(found)
        lock.unlock()
        return found
    }

    /// Variables as the user's interactive login shell sets them (an app started from the Dock
    /// has launchd's environment, without what shell profiles export). Not cached; blocks for up
    /// to 5 seconds. A variable the shell leaves unset or empty is absent.
    static func shellEnv(_ names: [String]) -> [String: String] {
        let shell = ProcessInfo.processInfo.environment["SHELL"] ?? "/bin/zsh"
        let marker = "__OROCHI_ENV__"
        // One line per variable, between markers, so whatever rc files print is ignored.
        let script = names.map { "printf '\\n\(marker)\($0)=%s\\n' \"$\($0)\"" }.joined(separator: "; ")
        let p = Process()
        p.executableURL = URL(fileURLWithPath: shell)
        p.arguments = ["-ilc", script]
        let out = Pipe()
        p.standardOutput = out
        p.standardError = FileHandle.nullDevice
        p.standardInput = FileHandle.nullDevice
        var env: [String: String] = [:]
        guard (try? p.run()) != nil else { return env }
        // An interactive shell can hang on a prompt: give it a few seconds.
        DispatchQueue.global().asyncAfter(deadline: .now() + 5) { if p.isRunning { p.terminate() } }
        let data = out.fileHandleForReading.readDataToEndOfFile()
        p.waitUntilExit()
        let text = String(data: data, encoding: .utf8) ?? ""
        for line in text.split(separator: "\n") where line.hasPrefix(marker) {
            let kv = line.dropFirst(marker.count)
            guard let eq = kv.firstIndex(of: "=") else { continue }
            let k = String(kv[..<eq]), v = String(kv[kv.index(after: eq)...])
            if names.contains(k), !v.isEmpty { env[k] = v }
        }
        return env
    }

    /// Environment for `orochi` processes: ours, with the shell's ssh agent.
    static func environment() -> [String: String] {
        var env = ProcessInfo.processInfo.environment
        if let sock = shellSSHAuthSock() { env["SSH_AUTH_SOCK"] = sock }
        return env
    }

    /// Run an executable and capture trimmed stdout and stderr; nil if it cannot be launched.
    static func exec(_ exe: String, _ args: [String]) -> CLIResult? {
        let p = Process()
        p.executableURL = URL(fileURLWithPath: exe)
        p.arguments = args
        if exe != "/bin/zsh" { p.environment = environment() }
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

    /// Like `run`, but hands each stdout line to `onLine` as it arrives (for progress output).
    static func stream(_ args: [String], onLine: (String) -> Void) -> CLIResult? {
        guard let orochi = find() else { return nil }
        let p = Process()
        p.executableURL = URL(fileURLWithPath: orochi)
        p.arguments = args
        p.environment = environment()
        let outPipe = Pipe()
        let errPipe = Pipe()
        p.standardOutput = outPipe
        p.standardError = errPipe
        do { try p.run() } catch { return nil }
        var errData = Data()
        let group = DispatchGroup()
        group.enter()
        DispatchQueue.global().async {
            errData = errPipe.fileHandleForReading.readDataToEndOfFile()
            group.leave()
        }
        var out = ""
        var buf = Data()
        let reader = outPipe.fileHandleForReading
        while true {
            let chunk = reader.availableData
            if chunk.isEmpty { break }
            buf.append(chunk)
            while let nl = buf.firstIndex(of: 0x0A) {
                let line = String(data: buf[buf.startIndex..<nl], encoding: .utf8) ?? ""
                buf.removeSubrange(buf.startIndex...nl)
                out += line + "\n"
                onLine(line)
            }
        }
        if !buf.isEmpty, let line = String(data: buf, encoding: .utf8) {
            out += line
            onLine(line)
        }
        group.wait()
        p.waitUntilExit()
        let err = String(data: errData, encoding: .utf8)?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        return CLIResult(status: p.terminationStatus, out: out.trimmingCharacters(in: .whitespacesAndNewlines), err: err)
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

/// Why a profile could not be reached: `orochi profile connect --json`'s `error` object, or a
/// plain message (`title`) when the CLI gave none.
struct ResolveError: Error {
    let title: String
    var hint = ""
    var detail = ""
    var log: String?
}

/// A step of `orochi profile connect --json`'s `progress` lines.
struct ConnectProgress {
    let step: Int
    let steps: Int
    let text: String
}

/// The page shown while a window is not on the daemon's page: connecting (with progress) or
/// failed (with the reason and a retry countdown). Rendered from a state object, so updates do
/// not reload it. Its buttons post to the `orochiStatus` handler.
let statusPage = """
<!doctype html><html><head><meta charset="utf-8"><style>
:root { color-scheme: light dark; --bg:#f5f5f7; --fg:#1d1d1f; --mute:#6e6e73; --card:#fff; --line:#d2d2d7; --accent:#0a84ff; --bad:#d70015; --code:#f0f0f2; }
@media (prefers-color-scheme: dark) { :root { --bg:#1c1c1e; --fg:#f2f2f7; --mute:#98989f; --card:#2c2c2e; --line:#3a3a3c; --accent:#0a84ff; --bad:#ff6961; --code:#232325; } }
* { box-sizing: border-box; }
body { margin:0; height:100vh; display:grid; place-items:center; background:var(--bg); color:var(--fg); font:14px/1.5 -apple-system, system-ui, sans-serif; -webkit-user-select:text; }
.card { width:min(36em, calc(100vw - 32px)); background:var(--card); border:1px solid var(--line); border-radius:12px; padding:24px 28px; }
.who { color:var(--mute); font-size:12px; letter-spacing:.04em; text-transform:uppercase; margin:0 0 6px; }
h1 { font-size:18px; margin:0 0 12px; font-weight:600; }
.bar { height:6px; border-radius:3px; background:var(--line); overflow:hidden; position:relative; }
.fill { position:absolute; inset:0 auto 0 0; width:0; background:var(--accent); border-radius:3px; transition:width .4s ease; }
.indet .fill { width:30%; animation:slide 1.2s ease-in-out infinite; }
@keyframes slide { from { left:-30%; } to { left:100%; } }
.steps { display:flex; justify-content:space-between; color:var(--mute); font-size:12px; margin-top:8px; }
.hint { margin:0 0 12px; }
pre { background:var(--code); border-radius:8px; padding:10px 12px; margin:0 0 12px; white-space:pre-wrap; word-break:break-word; font:12px ui-monospace, Menlo, monospace; }
.bad h1 { color:var(--bad); }
.row { display:flex; gap:8px; align-items:center; flex-wrap:wrap; margin-top:16px; }
button { font:inherit; font-size:13px; padding:5px 14px; border-radius:6px; border:1px solid var(--line); background:var(--card); color:var(--fg); cursor:default; }
button.primary { background:var(--accent); border-color:var(--accent); color:#fff; }
.later { color:var(--mute); font-size:12px; margin-left:auto; }
.switch { border-top:1px solid var(--line); margin-top:20px; padding-top:14px; }
.switch .label { color:var(--mute); font-size:12px; }
.switch .row { margin-top:0; }
code { font:12px ui-monospace, Menlo, monospace; background:var(--code); padding:1px 4px; border-radius:4px; }
[hidden] { display:none !important; }
</style></head><body><div class="card" id="card">
<p class="who" id="who"></p><h1 id="title"></h1>
<div id="progress"><div class="bar" id="bar"><div class="fill" id="fill"></div></div><div class="steps"><span id="text"></span><span id="count"></span></div></div>
<div id="failure" hidden><p class="hint" id="hint"></p><pre id="detail"></pre></div>
<div class="row" id="actions" hidden><button class="primary" id="retry">Try Again</button><button id="edit">Edit Profiles…</button><button id="log">Show Log</button><span class="later" id="later"></span></div>
<div class="switch" id="switch" hidden><div class="row"><span class="label">Switch to</span><span class="row" id="others"></span></div></div>
</div><script>
var post = function (t) { window.webkit.messageHandlers.orochiStatus.postMessage({ type: t }); };
document.getElementById('retry').onclick = function () { post('retry'); };
document.getElementById('edit').onclick = function () { post('editProfiles'); };
document.getElementById('log').onclick = function () { post('openLog'); };
var $ = function (id) { return document.getElementById(id); };
// Plain text only: everything here comes from the CLI and ssh.
var md = function (el, s) {
  el.textContent = '';
  String(s || '').split('`').forEach(function (part, i) {
    if (i % 2) { var c = document.createElement('code'); c.textContent = part; el.appendChild(c); }
    else el.appendChild(document.createTextNode(part));
  });
};
window.orochiStatus = function (st) {
  var failed = st.mode === 'failed';
  $('card').className = 'card' + (failed ? ' bad' : '');
  $('who').textContent = st.profile;
  $('title').textContent = st.title;
  $('progress').hidden = failed;
  $('failure').hidden = !failed;
  $('actions').hidden = !failed;
  if (failed) {
    md($('hint'), st.hint); $('hint').hidden = !st.hint;
    $('detail').textContent = st.detail || ''; $('detail').hidden = !st.detail;
    $('log').hidden = !st.log; $('edit').hidden = !st.remote;
    $('later').textContent = st.later || '';
  } else {
    var known = st.steps > 0;
    $('bar').className = 'bar' + (known ? '' : ' indet');
    $('fill').style.width = known ? Math.round(100 * st.step / st.steps) + '%' : '';
    $('text').textContent = st.text || '';
    $('count').textContent = known ? st.step + ' of ' + st.steps : '';
  }
  // Other profiles, so a window stuck on an unreachable host is not a dead end.
  var others = st.others || [];
  $('switch').hidden = others.length === 0;
  var box = $('others');
  if (box.dataset.names !== others.join(',')) {
    box.dataset.names = others.join(',');
    box.textContent = '';
    others.forEach(function (n) {
      var b = document.createElement('button');
      b.textContent = n;
      b.onclick = function () { window.webkit.messageHandlers.orochiStatus.postMessage({ type: 'openProfile', name: n }); };
      box.appendChild(b);
    });
  }
};
if (window.__orochiStatusState) window.orochiStatus(window.__orochiStatusState);
</script></body></html>
"""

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
    /// Not on the daemon's page: the status page (connecting or failed) is up.
    private(set) var showingRetry = true
    /// The status page's current state (`orochiStatus(state)` in `statusPage`).
    private var status: [String: Any] = [:]
    private var statusLoaded = false
    private var nextRetry: Date?
    private var lastLog: String?
    private var isRemote: Bool { name != "local" }

    init(name: String, app: AppDelegate) {
        self.name = name
        self.app = app
        let cfg = WKWebViewConfiguration()
        cfg.websiteDataStore = .default()
        // Per-window content controller: the token and host scripts differ per profile.
        cfg.userContentController = userContent
        // Activity Monitor names a page's process after its origin ("http://127.0.0.1:7878") unless told
        // otherwise. Private API, so only when this WebKit has it.
        let setProcessName = NSSelectorFromString("_setProcessDisplayName:")
        if cfg.responds(to: setProcessName) {
            cfg.perform(setProcessName, with: name == "local" ? "Orochi Web Content" : "Orochi Web Content (\(name))")
        }
        webView = WKWebView(frame: .zero, configuration: cfg)
        window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 1200, height: 800),
                          styleMask: [.titled, .closable, .miniaturizable, .resizable],
                          backing: .buffered, defer: false)
        super.init()
        userContent.add(self, name: "notify")
        userContent.add(self, name: "orochiHost")
        userContent.add(self, name: "orochiStatus")
        userContent.add(self, name: "orochiReauth")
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

        // Failed: retry when the countdown runs out (local every 4s; remote every 30s, since
        // each try is an ssh login).
        retryTimer = Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { [weak self] _ in
            // A hidden window (switched away from) does not retry: each try may be an ssh login.
            guard let self = self, self.showingRetry, !self.loading, self.window.isVisible,
                  let at = self.nextRetry else { return }
            let left = Int(at.timeIntervalSinceNow.rounded(.up))
            if left <= 0 {
                self.load(auto: true)
            } else if self.isRemote {
                self.status["later"] = "Retrying in \(left)s"
                self.renderStatus()
            }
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
        var bridge: [String: Any] = ["app": "macos", "profile": name, "profiles": profiles, "pasteImages": true]
        if let font = app?.terminalFont { bridge["terminal"] = font }
        add("window.__orochiHost = \(jsLiteral(bridge));")
        // The token only lives in memory (WebKit persists localStorage to disk): a global the web
        // client reads, and any `orochi.token` an older build stored is removed.
        if let o = origin {
            var src = "if (location.origin === \(jsString(o.absoluteString))) { "
                + "try { localStorage.removeItem('orochi.token') } catch (e) {} "
            if let t = token { src += "window.__OROCHI_TOKEN__ = \(jsString(t)); " }
            add(src + "}")
        }
    }

    // MARK: URL resolution

    /// Ask the CLI for this profile's URL and token. `legacy` (old CLI without `profile`) uses
    /// `orochi open --print-url`, whose URL carries `?token=`. Blocking: call off the main thread.
    /// `refresh`: the page's token died with a daemon restart. Every `profile connect` mints a new
    /// session anyway, so this only marks the call.
    static func resolve(name: String, legacy: Bool, refresh: Bool = false,
                        progress: @escaping (ConnectProgress) -> Void) -> Result<Resolved, ResolveError> {
        guard CLI.find() != nil else {
            return .failure(ResolveError(title: "Could not find the orochi CLI.",
                                         hint: "Install it with `make install` (it goes to ~/.local/bin)."))
        }
        if legacy {
            guard let r = CLI.run(["open", "--print-url"]), r.status == 0, let u = URL(string: r.out) else {
                return .failure(ResolveError(title: "Could not get the daemon URL from `orochi open --print-url`."))
            }
            return .success(split(u))
        }
        // One JSON object per line: `progress` steps, then the result or an `error`.
        var result: [String: Any]?
        var failure: ResolveError?
        let r = CLI.stream(["profile", "connect", name, "--json"]) { line in
            guard let d = line.data(using: .utf8),
                  let o = (try? JSONSerialization.jsonObject(with: d)) as? [String: Any] else { return }
            if let p = o["progress"] as? [String: Any] {
                progress(ConnectProgress(step: p["step"] as? Int ?? 0, steps: p["steps"] as? Int ?? 0,
                                         text: p["text"] as? String ?? ""))
            } else if let e = o["error"] as? [String: Any] {
                failure = ResolveError(title: e["title"] as? String ?? "Could not connect.",
                                       hint: e["hint"] as? String ?? "", detail: e["detail"] as? String ?? "",
                                       log: e["log"] as? String)
            } else if o["url"] != nil {
                result = o
            }
        }
        guard let r = r else {
            return .failure(ResolveError(title: "Could not run `orochi profile connect \(name)`."))
        }
        if let f = failure { return .failure(f) }
        guard r.status == 0 else {
            return .failure(ResolveError(title: "`orochi profile connect \(name)` failed (exit \(r.status)).", detail: r.err))
        }
        guard let o = result, let s = o["url"] as? String, let u = URL(string: s) else {
            return .failure(ResolveError(title: "Unexpected output from `orochi profile connect \(name) --json`.",
                                         hint: "The installed orochi CLI may be older than this app: run `make install`."))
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
    /// `auto`: a retry from the failed page's countdown; it keeps the failure on screen until
    /// the CLI reports progress (local connects are instant, so the page does not flicker).
    func load(reload: Bool = false, auto: Bool = false, refresh: Bool = false) {
        guard !loading else { return }
        loading = true
        nextRetry = nil
        if showingRetry {
            if auto {
                status["later"] = "Retrying…"
                renderStatus()
            } else {
                showConnecting(ConnectProgress(step: 0, steps: 0, text: ""))
            }
        }
        let name = self.name
        let legacy = name == "local" && !(app?.cliProfiles ?? false)
        DispatchQueue.global().async {
            let r = ProfileWindow.resolve(name: name, legacy: legacy, refresh: refresh) { p in
                DispatchQueue.main.async { if self.showingRetry { self.showConnecting(p) } }
            }
            DispatchQueue.main.async { self.resolved(r, reload: reload) }
        }
    }

    private func resolved(_ r: Result<Resolved, ResolveError>, reload: Bool) {
        let res: Resolved
        switch r {
        case .failure(let e):
            loading = false
            showFailure(e)
            return
        case .success(let v): res = v
        }
        var c = URLComponents(url: res.url, resolvingAgainstBaseURL: false)
        c?.path = ""
        c?.query = nil
        c?.fragment = nil
        guard let origin = c?.url else {
            loading = false
            showFailure(ResolveError(title: "Invalid server URL."))
            return
        }
        self.origin = origin
        var health = URLRequest(url: origin.appendingPathComponent("api/health"))
        health.timeoutInterval = 2
        URLSession.shared.dataTask(with: health) { _, resp, _ in
            DispatchQueue.main.async {
                self.loading = false
                guard (resp as? HTTPURLResponse)?.statusCode == 200 else {
                    self.showFailure(ResolveError(title: "The orochi daemon is not reachable at \(origin.absoluteString).",
                                                  hint: self.isRemote ? "" : "Start it with `orochi daemon`."))
                    return
                }
                self.token = res.token
                self.installScripts()
                if reload && !self.showingRetry {
                    self.webView.reload()
                } else {
                    self.showingRetry = false
                    self.statusLoaded = false
                    self.webView.load(URLRequest(url: res.url))
                }
            }
        }.resume()
    }

    /// Reload the page, re-resolving the token; from the retry page, retry.
    func reload() { load(reload: true) }

    /// The page got a 401 (a session token dies with the daemon): mint a new token through the
    /// CLI and reload with it. `load` ignores the call while a connect is already running, which
    /// is the debounce; the page itself posts at most once per 10s.
    private func reauth() {
        guard !showingRetry else { return }
        load(reload: true, refresh: true)
    }

    /// Put the status page up (once) and render `status` into it.
    private func renderStatus() {
        status["profile"] = name == "local" ? "orochi" : "orochi — \(name)"
        status["remote"] = isRemote
        status["others"] = (app?.profiles ?? []).map(\.name).filter { $0 != name }
        let js = "window.__orochiStatusState = \(jsLiteral(status)); window.orochiStatus && window.orochiStatus(window.__orochiStatusState);"
        if statusLoaded {
            webView.evaluateJavaScript(js, completionHandler: nil)
        } else {
            statusLoaded = true
            // The state goes in before the page's script, which renders it on load.
            let html = statusPage.replacingOccurrences(of: "<script>", with: "<script>\(js)\n")
            webView.loadHTMLString(html, baseURL: URL(string: "about:blank"))
        }
    }

    private func showConnecting(_ p: ConnectProgress) {
        showingRetry = true
        let target = isRemote ? name : "the local daemon"
        status = ["mode": "connecting", "title": "Connecting to \(target)…",
                  "text": p.text.isEmpty ? "Starting" : p.text, "step": p.step, "steps": p.steps]
        renderStatus()
    }

    private func showFailure(_ e: ResolveError) {
        showingRetry = true
        let wait: TimeInterval = isRemote ? 30 : 4
        nextRetry = Date().addingTimeInterval(wait)
        lastLog = e.log
        var st: [String: Any] = ["mode": "failed", "title": e.title, "hint": e.hint, "detail": e.detail,
                                 "later": isRemote ? "Retrying in \(Int(wait))s" : "Retrying every few seconds"]
        if let l = e.log { st["log"] = l }
        status = st
        renderStatus()
    }

    /// A load of the daemon's page failed.
    func showRetry(_ msg: String) { showFailure(ResolveError(title: msg)) }

    func webView(_ w: WKWebView, didFailProvisionalNavigation nav: WKNavigation!, withError e: Error) {
        if (e as NSError).code == NSURLErrorCancelled { return }
        showRetry("Failed to load: \(e.localizedDescription)")
    }

    func webView(_ w: WKWebView, didFinish nav: WKNavigation!) {
        if !showingRetry, let t = w.title, !t.isEmpty {
            pageTitle = t
            updateTitle()
        }
        if !showingRetry, let c = pendingClick {
            pendingClick = nil
            // Give the app a moment to mount its hash router.
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) { self.runClick(tag: c.tag, route: c.route) }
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

    /// Open a link that leaves the app. Web and mail links open directly; `file:` links are only
    /// revealed in Finder, never opened; other apps' schemes ask first, showing the full URL, because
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
        if scheme == "file" {
            // Never open: a planted .command/.app would run. Showing it in Finder is safe.
            if url.isFileURL, FileManager.default.fileExists(atPath: url.path) {
                NSWorkspace.shared.activateFileViewerSelecting([url])
            }
            return
        }
        let a = NSAlert()
        a.alertStyle = .warning
        a.messageText = "Open this \(scheme): link?"
        a.informativeText = "\(url.absoluteString)\n\nThe link is not a web page. Only open it if you expected it; links can come from other people's PR text."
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

    /// `<input type="file">` (the composer's attach button): WKWebView shows no picker unless the
    /// app does.
    func webView(_ w: WKWebView, runOpenPanelWith p: WKOpenPanelParameters, initiatedByFrame f: WKFrameInfo,
                 completionHandler: @escaping ([URL]?) -> Void) {
        let panel = NSOpenPanel()
        panel.canChooseFiles = true
        panel.canChooseDirectories = p.allowsDirectories
        panel.allowsMultipleSelection = p.allowsMultipleSelection
        panel.beginSheetModal(for: window) { r in
            completionHandler(r == .OK ? panel.urls : nil)
        }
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
        if m.name == "orochiReauth" {
            // Only the daemon's own page (not the status page); the body is an empty object.
            guard m.frameInfo.isMainFrame, isInternal(m.frameInfo.request.url) else { return }
            reauth()
            return
        }
        guard let d = m.body as? [String: Any], let type = d["type"] as? String else { return }
        if m.name == "orochiStatus" {
            // Only the status page (about:blank, shown while not on the daemon's page).
            guard showingRetry, m.frameInfo.isMainFrame, m.frameInfo.request.url?.scheme == "about" else { return }
            switch type {
            case "retry": load()
            case "editProfiles": app?.editProfiles()
            case "openProfile":
                // Switch away: open the other profile and hide this window, which stops retrying
                // until it is shown again (Window menu, Cmd-1..9).
                guard let n = d["name"] as? String, n != name, let app = app else { break }
                app.openProfile(n)
                window.orderOut(nil)
            case "openLog":
                if let l = lastLog { NSWorkspace.shared.open(URL(fileURLWithPath: l)) }
            default: break
            }
            return
        }
        if m.name == "orochiHost" {
            // Only the daemon's own page may drive the host.
            guard m.frameInfo.isMainFrame, isInternal(m.frameInfo.request.url) else { return }
            switch type {
            case "openProfile":
                if let n = d["name"] as? String { app?.openProfile(n) }
            case "editProfiles":
                app?.editProfiles()
            case "editConfig":
                app?.editConfig()
            case "pasteImages":
                guard let id = d["id"] as? Int, let text = d["text"] as? String else { break }
                let images = pastedImages(NSPasteboard.general, text: text)
                webView.evaluateJavaScript(
                    "window.__orochiPasteImages && window.__orochiPasteImages(\(id), \(jsLiteral(images)))",
                    completionHandler: nil)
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
        // A window that is still loading (just created for this click, or reconnecting) has no
        // page to route yet: hold the click until the page has loaded.
        if webView.isLoading || webView.url == nil || showingRetry {
            pendingClick = (tag, route)
            return
        }
        runClick(tag: tag, route: route)
    }

    /// A click waiting for the page to load (see `notificationClicked`).
    private var pendingClick: (tag: String, route: String)?

    private func runClick(tag: String, route: String) {
        // Fire the instance's onclick (which navigates); fall back to the route if the page was reloaded.
        let js = "(function(){ var n = window.__orochiNotifyClick; if (n) n(\(jsString(tag)));"
            + " var r = \(jsString(route)); if (r.indexOf('#/') === 0 && !location.hash) location.hash = r; })()"
        webView.evaluateJavaScript(js, completionHandler: nil)
    }
}
