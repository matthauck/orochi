import OrochiKit
import SwiftUI
import UIKit
import WebKit

/// JSON-encode one value as a JS literal (strings are quoted and escaped); "null" on failure.
func jsLiteral<T: Encodable>(_ value: T) -> String {
    guard let data = try? JSONEncoder().encode(value), let s = String(data: data, encoding: .utf8) else { return "null" }
    return s
}

/// Owns the one WKWebView for a session. It outlives reconnects: the web client reconnects its
/// own WebSocket and refetches, so only the injected scripts are refreshed.
@MainActor
final class DaemonWebHost: NSObject {
    struct Config: Equatable {
        var origin: URL
        var token: String?
        var profileName: String
        var profileNames: [String]
        /// Demo mode: switch the web client to its built-in mock backend.
        var mock: Bool
    }

    let webView: WKWebView
    var onOpenProfile: ((String) -> Void)?
    var onEditProfiles: (() -> Void)?
    /// The page got a 401 (its session token is gone): the app should fetch a new one.
    var onReauth: (() -> Void)?
    /// The page moved to another hash route (nil = its root); the app remembers it per host.
    var onRouteChange: ((String?) -> Void)?
    /// The hash route the page is on (or should come up on): reloads land here, not on the root.
    var route: String?

    private let controller = WKUserContentController()
    private var config: Config?
    private var loadedOK = false
    /// A deep-link route to apply once the page has loaded (once).
    private var pendingRoute: String?
    private var urlObservation: NSKeyValueObservation?

    override init() {
        let cfg = WKWebViewConfiguration()
        cfg.userContentController = controller
        webView = WKWebView(frame: .zero, configuration: cfg)
        super.init()
        controller.add(WeakScriptHandler(self), name: "orochiHost")
        controller.add(WeakScriptHandler(self), name: "orochiReauth")
        webView.navigationDelegate = self
        webView.uiDelegate = self
        webView.allowsBackForwardNavigationGestures = false
        // Edge to edge: the web client pads for the safe areas itself (env(safe-area-inset-*)),
        // and the page background shows through before and under it (no white strip).
        webView.scrollView.contentInsetAdjustmentBehavior = .never
        webView.isOpaque = false
        webView.backgroundColor = .clear
        webView.scrollView.backgroundColor = .clear
        // No ˄ ˅ ✓ bar over the keyboard: it only takes space; the composer sends on its own.
        webView.hideInputAccessoryBar()
        #if DEBUG
        webView.isInspectable = true
        #endif
        // Hash changes are same-document navigations; `url` follows them.
        urlObservation = webView.observe(\.url, options: [.new]) { [weak self] webView, _ in
            MainActor.assumeIsolated { self?.urlChanged(webView.url) }
        }
    }

    private func urlChanged(_ url: URL?) {
        guard let url, let c = config, Self.origin(of: url) == Self.origin(of: c.origin) else { return }
        let r = DeepLink.route(ofPage: url)
        guard r != route else { return }
        route = r
        onRouteChange?(r)
    }

    func tearDown() {
        controller.removeAllUserScripts()
        controller.removeScriptMessageHandler(forName: "orochiHost")
        controller.removeScriptMessageHandler(forName: "orochiReauth")
        webView.stopLoading()
        webView.navigationDelegate = nil
        webView.uiDelegate = nil
        onOpenProfile = nil
        onEditProfiles = nil
        onReauth = nil
        onRouteChange = nil
        urlObservation?.invalidate()
        urlObservation = nil
    }

    /// Hand the page a new token (read at document start) and reload it.
    func replaceToken(_ token: String) {
        guard var c = config else { return }
        c.token = token
        apply(c)
    }

    /// Install the scripts for `new` and load the page if it is not (successfully) loaded, or if
    /// the token or origin changed (the token is only read at document start).
    func apply(_ new: Config) {
        let old = config
        config = new
        installScripts(new)
        let changed = old.map { $0.token != new.token || $0.origin != new.origin } ?? true
        if changed || !loadedOK || webView.url == nil {
            load()
        }
    }

    /// Load the page fresh, straight onto the route it was on.
    private func load() {
        guard let c = config else { return }
        loadedOK = false
        webView.load(URLRequest(url: DeepLink.pageURL(origin: c.origin, route: route)))
    }

    /// Go to a hash route (`#/task/<id>`) in the SPA without reloading. Applied now when the page is
    /// loaded, otherwise once it finishes loading. Unsafe routes are ignored.
    func navigate(toRoute route: String) {
        guard let route = DeepLink.safeRoute(route) else { return }
        if loadedOK && !webView.isLoading {
            applyRoute(route)
        } else {
            pendingRoute = route
        }
    }

    private func applyRoute(_ route: String) {
        webView.evaluateJavaScript("location.hash = \(jsLiteral(route));", completionHandler: nil)
    }

    private struct Bridge: Encodable {
        struct P: Encodable { let name: String; let kind = "ssh" }
        let app = "ios"
        let profile: String
        let profiles: [P]
    }

    private func installScripts(_ c: Config) {
        controller.removeAllUserScripts()
        func add(_ src: String) {
            controller.addUserScript(WKUserScript(source: src, injectionTime: .atDocumentStart, forMainFrameOnly: true))
        }
        let bridge = Bridge(profile: c.profileName, profiles: c.profileNames.map { Bridge.P(name: $0) })
        add("window.__orochiHost = \(jsLiteral(bridge));")
        let origin = jsLiteral(Self.origin(of: c.origin))
        // The token only lives in memory (WebKit persists localStorage to disk): a global the web
        // client reads, and any `orochi.token` an older build stored is removed.
        var tokenScript = "if (location.origin === \(origin)) { try { localStorage.removeItem('orochi.token') } catch (e) {} "
        if let token = c.token { tokenScript += "window.__OROCHI_TOKEN__ = \(jsLiteral(token)); " }
        add(tokenScript + "}")
        if c.mock {
            add("if (location.origin === \(origin)) try { localStorage.setItem('orochi.mock', '1') } catch (e) {}")
        }
    }

    static func origin(of url: URL) -> String {
        let scheme = url.scheme ?? "http"
        let host = url.host ?? ""
        if let port = url.port { return "\(scheme)://\(host):\(port)" }
        return "\(scheme)://\(host)"
    }

    fileprivate func handle(_ body: Any, from name: String) {
        if name == "orochiReauth" {
            onReauth?()
            return
        }
        handle(body)
    }

    private func handle(_ body: Any) {
        guard let dict = body as? [String: Any], let type = dict["type"] as? String else { return }
        switch type {
        case "openProfile":
            if let name = dict["name"] as? String { onOpenProfile?(name) }
        case "editProfiles":
            onEditProfiles?()
        default:
            break
        }
    }

    private func openExternally(_ url: URL) {
        UIApplication.shared.open(url)
    }
}

/// WKUserContentController retains its handlers; go through a weak reference to avoid a cycle.
private final class WeakScriptHandler: NSObject, WKScriptMessageHandler {
    weak var target: DaemonWebHost?
    init(_ target: DaemonWebHost) { self.target = target }

    func userContentController(_ controller: WKUserContentController, didReceive message: WKScriptMessage) {
        let body = message.body
        let name = message.name
        Task { @MainActor [weak target] in target?.handle(body, from: name) }
    }
}

extension DaemonWebHost: WKNavigationDelegate {
    func webView(
        _ webView: WKWebView, decidePolicyFor action: WKNavigationAction,
        decisionHandler: @escaping (WKNavigationActionPolicy) -> Void
    ) {
        guard let url = action.request.url, action.targetFrame?.isMainFrame ?? true else {
            decisionHandler(.allow)
            return
        }
        switch url.scheme?.lowercased() {
        case "http", "https":
            if let c = config, Self.origin(of: url) == Self.origin(of: c.origin) {
                decisionHandler(.allow)
            } else {
                openExternally(url)
                decisionHandler(.cancel)
            }
        case "about", "blob", "data", "file":
            decisionHandler(.allow)
        default:
            openExternally(url)
            decisionHandler(.cancel)
        }
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        loadedOK = true
        if let route = pendingRoute {
            pendingRoute = nil
            applyRoute(route)
        }
    }
    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) { loadedOK = false }
    /// iOS reclaimed the page's process (usually while the app was in the background): bring it
    /// back where it was rather than leave a blank view.
    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) { load() }
    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
        loadedOK = false
    }
}

extension DaemonWebHost: WKUIDelegate {
    /// target=_blank / window.open: always Safari.
    func webView(
        _ webView: WKWebView, createWebViewWith configuration: WKWebViewConfiguration,
        for action: WKNavigationAction, windowFeatures: WKWindowFeatures
    ) -> WKWebView? {
        if let url = action.request.url, ["http", "https"].contains(url.scheme?.lowercased() ?? "") {
            openExternally(url)
        }
        return nil
    }

    func webView(
        _ webView: WKWebView, runJavaScriptAlertPanelWithMessage message: String,
        initiatedByFrame frame: WKFrameInfo, completionHandler: @escaping () -> Void
    ) {
        present(message: message, confirm: false) { _ in completionHandler() }
    }

    func webView(
        _ webView: WKWebView, runJavaScriptConfirmPanelWithMessage message: String,
        initiatedByFrame frame: WKFrameInfo, completionHandler: @escaping (Bool) -> Void
    ) {
        present(message: message, confirm: true, completion: completionHandler)
    }

    private func present(message: String, confirm: Bool, completion: @escaping (Bool) -> Void) {
        let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
        var top = scenes.flatMap(\.windows).first(where: \.isKeyWindow)?.rootViewController
        while let next = top?.presentedViewController { top = next }
        guard let top else {
            completion(false)
            return
        }
        let alert = UIAlertController(title: nil, message: message, preferredStyle: .alert)
        if confirm { alert.addAction(UIAlertAction(title: "Cancel", style: .cancel) { _ in completion(false) }) }
        alert.addAction(UIAlertAction(title: "OK", style: .default) { _ in completion(true) })
        top.present(alert, animated: true)
    }
}

extension WKWebView {
    /// Drop the form accessory bar (previous / next / done) WebKit puts over the keyboard. The bar
    /// is the `inputAccessoryView` of the web view's content view, so the content view is moved to
    /// a runtime subclass that returns nil for it (public ObjC runtime calls only; no-op if
    /// WebKit's view tree ever changes).
    func hideInputAccessoryBar() {
        guard let content = scrollView.subviews.first(where: {
            NSStringFromClass(type(of: $0)).hasPrefix("WKContent")
        }) else { return }
        let base: AnyClass = type(of: content)
        let name = NSStringFromClass(base) + "_OrochiNoAccessory"
        let selector = #selector(getter: UIResponder.inputAccessoryView)
        var cls: AnyClass? = NSClassFromString(name)
        if cls == nil, let made = objc_allocateClassPair(base, name, 0),
           let method = class_getInstanceMethod(base, selector) {
            let block: @convention(block) (AnyObject) -> UIView? = { _ in nil }
            class_addMethod(made, selector, imp_implementationWithBlock(block), method_getTypeEncoding(method))
            objc_registerClassPair(made)
            cls = made
        }
        if let cls { object_setClass(content, cls) }
    }
}

struct DaemonWebView: UIViewRepresentable {
    let host: DaemonWebHost

    func makeUIView(context: Context) -> WKWebView { host.webView }
    func updateUIView(_ uiView: WKWebView, context: Context) {}
}
