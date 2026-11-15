import Foundation
import LocalAuthentication
import Observation
import OrochiKit
import SwiftUI

enum ConnectionState: Equatable {
    case idle
    case connecting(TunnelProgress?)
    case connected(TunnelEndpoint)
    case reconnecting
    case failed(TunnelError)
}

/// What the app is showing: a host's daemon, or the bundled demo. nil = the host list.
enum Session: Equatable {
    case host(UUID)
    case demo
}

struct ProfileDraft: Identifiable {
    let id = UUID()
    var profile: HostProfile
    var isNew: Bool
}

struct PendingTrust: Identifiable {
    var id: UUID { profileID }
    let profileID: UUID
    let profileName: String
    let hostKey: String
    var fingerprint: String { HostKeyFingerprint.sha256(openSSH: hostKey) ?? hostKey }
}

@MainActor @Observable
final class AppModel {
    var profiles: [HostProfile] {
        didSet { Self.saveProfiles(profiles) }
    }
    var lastProfileID: UUID? {
        didSet { UserDefaults.standard.set(lastProfileID?.uuidString, forKey: Self.lastKey) }
    }
    /// How long the app may be in the background before it locks again (stored like the other
    /// settings; no "off").
    var appLockTimeout: AppLockTimeout {
        didSet { UserDefaults.standard.set(appLockTimeout.rawValue, forKey: Self.lockTimeoutKey) }
    }
    /// The app always starts locked. Content is covered while true; nothing is torn down.
    private(set) var isLocked = true
    /// Why the device could not be authenticated (no passcode, or an evaluation error); nil if none.
    private(set) var lockIssue: String?
    private(set) var lockNeedsPasscode = false
    var session: Session?
    var state: ConnectionState = .idle
    var webHost: DaemonWebHost?
    var editor: ProfileDraft?
    var pendingTrust: PendingTrust?
    var alertMessage: String?
    /// A deep-link route waiting for its page (handed to the web host once there is one).
    @ObservationIgnored private var pendingRoute: String?
    private(set) var deviceKey: DeviceKey?

    @ObservationIgnored private var tunnel: SSHTunnel?
    @ObservationIgnored private var demoServer: StaticFileServer?
    @ObservationIgnored private var task: Task<Void, Never>?
    @ObservationIgnored private var stopTask: Task<Void, Never>?
    @ObservationIgnored private var generation = 0
    @ObservationIgnored private var isActive = true
    @ObservationIgnored private var loopRunning = false
    @ObservationIgnored private var attempting = false
    @ObservationIgnored private var reauthRunning = false
    @ObservationIgnored private var backgroundedAt: Date?
    @ObservationIgnored private var promptedThisLock = false
    @ObservationIgnored private var authenticating = false
    @ObservationIgnored var clock: () -> Date = Date.init

    private static let profilesKey = "hostProfiles"
    private static let lastKey = "lastProfileID"
    private static let lockTimeoutKey = "appLockTimeout"
    /// Profile id → the hash route its page was last on, so reopening a host lands there.
    private static let lastRoutesKey = "lastRoutes"

    init() {
        appLockTimeout = AppLockTimeout(stored: UserDefaults.standard.string(forKey: Self.lockTimeoutKey))
        if let data = UserDefaults.standard.data(forKey: Self.profilesKey),
           let list = try? JSONDecoder().decode([HostProfile].self, from: data) {
            profiles = list
        } else {
            profiles = []
        }
        lastProfileID = UserDefaults.standard.string(forKey: Self.lastKey).flatMap(UUID.init(uuidString:))
    }

    private static func saveProfiles(_ list: [HostProfile]) {
        if let data = try? JSONEncoder().encode(list) {
            UserDefaults.standard.set(data, forKey: profilesKey)
        }
    }

    var lastProfile: HostProfile? {
        lastProfileID.flatMap { id in profiles.first { $0.id == id } }
    }

    var activeProfile: HostProfile? {
        if case .host(let id)? = session { return profiles.first { $0.id == id } }
        return nil
    }

    // MARK: Profiles

    func newDraft() -> ProfileDraft {
        ProfileDraft(profile: HostProfile(name: "", host: "", user: ""), isNew: true)
    }

    func save(_ draft: ProfileDraft, profile: HostProfile) {
        if let i = profiles.firstIndex(where: { $0.id == profile.id }) {
            profiles[i] = profile
        } else {
            profiles.append(profile)
        }
    }

    func delete(_ profile: HostProfile) {
        if session == .host(profile.id) { closeSession() }
        profiles.removeAll { $0.id == profile.id }
        if lastProfileID == profile.id { lastProfileID = nil }
        Self.saveLastRoute(nil, for: profile.id)
    }

    // MARK: Last route

    private static func lastRoutes() -> [String: String] {
        UserDefaults.standard.dictionary(forKey: lastRoutesKey) as? [String: String] ?? [:]
    }

    private static func saveLastRoute(_ route: String?, for id: UUID) {
        var all = lastRoutes()
        all[id.uuidString] = route.flatMap(DeepLink.safeRoute)
        UserDefaults.standard.set(all, forKey: lastRoutesKey)
    }

    // MARK: Device key

    /// Loads (or creates) the device key on first use. Never called at launch.
    func loadDeviceKey() throws -> DeviceKey {
        if let deviceKey { return deviceKey }
        let key = try DeviceKeyStore.loadOrCreate(storage: KeychainKeyStorage())
        deviceKey = key
        return key
    }

    // MARK: Sessions

    func open(_ profile: HostProfile) {
        teardown()
        session = .host(profile.id)
        lastProfileID = profile.id
        connect()
    }

    func openProfile(named name: String) {
        if let p = profiles.first(where: { $0.name == name }) { open(p) }
    }

    // MARK: Deep links

    /// Handle an `orochi://` URL (see `DeepLink`): switch to the profile, then go to the route.
    func handle(url: URL) {
        guard let link = DeepLink.parse(url), case .profile(let name, let route) = link else { return }
        if name == "demo" {
            if session == .demo, webHost != nil {
                if let route { webHost?.navigate(toRoute: route) }
            } else {
                startDemo()
                pendingRoute = route
            }
            return
        }
        guard let profile = profiles.first(where: { $0.name == name }) else {
            closeSession()
            alertMessage = "No host named \(name)"
            return
        }
        if session == .host(profile.id) {
            if let webHost {
                if let route { webHost.navigate(toRoute: route) }
                return
            }
            if case .failed = state {} else {
                // Still connecting: the route is applied when the page is up.
                if let route { pendingRoute = route }
                return
            }
        }
        open(profile)
        pendingRoute = route
    }

    private func deliverPendingRoute(to host: DaemonWebHost) {
        guard let route = pendingRoute else { return }
        pendingRoute = nil
        host.navigate(toRoute: route)
    }

    func closeSession() {
        pendingRoute = nil
        teardown()
        session = nil
    }

    /// Try again after a failure (or the user trusting a host key).
    func retry() {
        if case .host? = session { connect() }
    }

    func trustPending() {
        guard let pending = pendingTrust,
              let i = profiles.firstIndex(where: { $0.id == pending.profileID }) else { return }
        profiles[i].trustedHostKey = pending.hostKey
        pendingTrust = nil
        retry()
    }

    func startDemo() {
        guard let root = Bundle.main.url(forResource: "web", withExtension: nil) else {
            alertMessage = "The web client is not bundled in this build. Run `make web`, then rebuild the app."
            return
        }
        teardown()
        session = .demo
        state = .connecting(nil)
        generation += 1
        let gen = generation
        task = Task { [weak self] in
            guard let self else { return }
            await self.stopTask?.value
            guard gen == self.generation else { return }
            let server = StaticFileServer(root: root, port: demoPort)
            self.demoServer = server
            do {
                let url = try await server.start()
                guard gen == self.generation else { return }
                let host = self.makeWebHost()
                host.apply(.init(origin: url, token: nil, profileName: "demo", profileNames: ["demo"], mock: true))
                self.webHost = host
                self.deliverPendingRoute(to: host)
                self.state = .idle
            } catch {
                guard gen == self.generation else { return }
                self.closeSession()
                self.alertMessage = "Could not start the demo: \(error.localizedDescription)"
            }
        }
    }

    // MARK: Connect

    private func connect() {
        guard case .host(let id)? = session, let profile = profiles.first(where: { $0.id == id }) else { return }
        generation += 1
        let gen = generation
        task?.cancel()
        state = .connecting(nil)
        task = Task { [weak self] in
            guard let self else { return }
            await self.stopTask?.value
            guard gen == self.generation else { return }
            do {
                let key: DeviceKey
                do {
                    key = try self.loadDeviceKey()
                } catch {
                    throw TunnelError.deviceKey(String(describing: error))
                }
                // Serve the bundled web client locally; only /api/* goes through the tunnel.
                let webRoot = Bundle.main.url(forResource: "web", withExtension: nil)
                let tunnel = SSHTunnel(profile: profile, key: key, webRoot: webRoot)
                self.armDrop(tunnel, gen)
                self.tunnel = tunnel
                let endpoint = try await tunnel.start { [weak self] progress in
                    Task { @MainActor in self?.setProgress(progress, gen) }
                }
                guard gen == self.generation else { return }
                self.didConnect(endpoint, profile: profile)
            } catch {
                guard gen == self.generation else { return }
                self.fail(error, profile: profile)
            }
        }
    }

    private func setProgress(_ p: TunnelProgress, _ gen: Int) {
        guard gen == generation, case .connecting = state else { return }
        state = .connecting(p)
    }

    private func armDrop(_ tunnel: SSHTunnel, _ gen: Int) {
        tunnel.onDrop = { [weak self] _ in
            Task { @MainActor [weak self] in self?.handleDrop(gen) }
        }
    }

    private func handleDrop(_ gen: Int) {
        guard gen == generation, case .connected = state else { return }
        state = .reconnecting
        reconnect(immediately: false)
    }

    private func didConnect(_ endpoint: TunnelEndpoint, profile: HostProfile) {
        state = .connected(endpoint)
        let config = DaemonWebHost.Config(
            origin: endpoint.url, token: endpoint.token, profileName: profile.name,
            profileNames: profiles.map(\.name), mock: false)
        if let webHost {
            webHost.apply(config)
            deliverPendingRoute(to: webHost)
        } else {
            let host = makeWebHost()
            // Come back where this host's page was, unless a deep link says where to go.
            if pendingRoute == nil { host.route = Self.lastRoutes()[profile.id.uuidString] }
            let id = profile.id
            host.onRouteChange = { route in Self.saveLastRoute(route, for: id) }
            host.apply(config)
            webHost = host
            deliverPendingRoute(to: host)
        }
    }

    private func makeWebHost() -> DaemonWebHost {
        let host = DaemonWebHost()
        host.onOpenProfile = { [weak self] name in self?.openProfile(named: name) }
        host.onEditProfiles = { [weak self] in self?.closeSession() }
        host.onReauth = { [weak self] in self?.reauth() }
        return host
    }

    private func fail(_ error: Error, profile: HostProfile) {
        let te = error as? TunnelError ?? .connectFailed(error.localizedDescription)
        if case .unknownHostKey(let key) = te {
            pendingTrust = PendingTrust(profileID: profile.id, profileName: profile.name, hostKey: key)
        }
        webHost?.tearDown()
        webHost = nil
        state = .failed(te)
    }

    // MARK: Reconnect

    private func isFatal(_ e: TunnelError) -> Bool {
        switch e {
        case .hostKeyChanged, .authRejected, .unknownHostKey: true
        default: false
        }
    }

    /// Reconnect the same tunnel with backoff (1, 2, 4 ... 30 s) while the app is active.
    private func reconnect(immediately: Bool) {
        guard let tunnel, case .host(let id)? = session else { return }
        generation += 1
        let gen = generation
        task?.cancel()
        state = .reconnecting
        armDrop(tunnel, gen)
        task = Task { [weak self] in
            var delay: UInt64 = 1
            var skipSleep = immediately
            self?.loopRunning = true
            defer { Task { @MainActor [weak self] in if self?.generation == gen { self?.loopRunning = false } } }
            while !Task.isCancelled {
                if !skipSleep {
                    try? await Task.sleep(nanoseconds: delay * 1_000_000_000)
                    delay = min(delay * 2, 30)
                }
                skipSleep = false
                guard let self, !Task.isCancelled, gen == self.generation, self.isActive else { return }
                guard let profile = self.profiles.first(where: { $0.id == id }) else { return }
                self.attempting = true
                do {
                    let endpoint = try await tunnel.start()
                    self.attempting = false
                    guard gen == self.generation else { return }
                    self.didConnect(endpoint, profile: profile)
                    return
                } catch {
                    self.attempting = false
                    guard gen == self.generation else { return }
                    let te = error as? TunnelError ?? .connectFailed(error.localizedDescription)
                    if self.isFatal(te) {
                        self.fail(te, profile: profile)
                        return
                    }
                }
            }
        }
    }

    /// The page's session token stopped working (the daemon restarted). Run the token command
    /// again over the live connection, hand the page the new token and reload it. Ignored while
    /// one is running; a dropped connection reconnects instead (which reads a fresh token too).
    private func reauth() {
        guard !reauthRunning, case .host(let id)? = session, case .connected = state, let tunnel,
              let profile = profiles.first(where: { $0.id == id }) else { return }
        guard tunnel.isConnected else {
            reconnect(immediately: true)
            return
        }
        reauthRunning = true
        let gen = generation
        Task { [weak self] in
            do {
                let token = try await tunnel.refreshToken()
                guard let self else { return }
                self.reauthRunning = false
                guard gen == self.generation else { return }
                self.webHost?.replaceToken(token)
            } catch {
                guard let self else { return }
                self.reauthRunning = false
                guard gen == self.generation else { return }
                self.fail(error, profile: profile)
            }
        }
    }

    // MARK: App lock

    private func lock() {
        isLocked = true
        promptedThisLock = false
        lockIssue = nil
        lockNeedsPasscode = false
        // Sheets and alerts sit above the cover; drop them so nothing shows through the lock.
        editor = nil
        pendingTrust = nil
        alertMessage = nil
    }

    /// The lock screen came to the foreground: prompt once per lock. The button retries.
    func autoPromptUnlock() {
        guard isLocked, !promptedThisLock else { return }
        promptedThisLock = true
        unlock()
    }

    /// Face ID / Touch ID with the device passcode as the fallback. With no passcode (or any other
    /// reason it cannot authenticate) the app stays locked and says why.
    func unlock() {
        guard isLocked, !authenticating else { return }
        let context = LAContext()
        var policyError: NSError?
        guard context.canEvaluatePolicy(.deviceOwnerAuthentication, error: &policyError) else {
            let code = (policyError as? LAError)?.code
            lockNeedsPasscode = code == .passcodeNotSet
            lockIssue = lockNeedsPasscode
                ? "Set a device passcode in Settings to use orochi"
                : (policyError?.localizedDescription ?? "This device cannot authenticate.")
            return
        }
        lockIssue = nil
        lockNeedsPasscode = false
        authenticating = true
        Task { [weak self] in
            var failure: Error?
            do {
                _ = try await context.evaluatePolicy(.deviceOwnerAuthentication, localizedReason: "Unlock Orochi")
            } catch {
                failure = error
            }
            guard let self else { return }
            self.authenticating = false
            if failure == nil {
                self.isLocked = false
                self.lockIssue = nil
            } else if let e = failure as? LAError, [.userCancel, .systemCancel, .appCancel].contains(e.code) {
                self.lockIssue = nil
            } else {
                self.lockIssue = failure?.localizedDescription
            }
        }
    }

    private func appLockPhaseChanged(_ phase: ScenePhase) {
        switch phase {
        case .background:
            if backgroundedAt == nil { backgroundedAt = clock() }
        case .active:
            if let at = backgroundedAt {
                backgroundedAt = nil
                if !isLocked, AppLockPolicy.shouldLock(backgroundedAt: at, now: clock(), timeout: appLockTimeout) {
                    lock()
                }
            }
        default:
            break  // .inactive also happens during the Face ID prompt; it is not "away"
        }
    }

    func scenePhaseChanged(_ phase: ScenePhase) {
        appLockPhaseChanged(phase)
        isActive = phase == .active
        guard phase == .active, case .host? = session, webHost != nil, let tunnel else { return }
        switch state {
        case .connected:
            if !tunnel.isConnected { reconnect(immediately: true) }
        case .reconnecting:
            // A loop that is sleeping (or ended while inactive) restarts now; one mid-attempt keeps going.
            if !loopRunning || !attempting { reconnect(immediately: true) }
        default:
            break
        }
    }

    // MARK: Teardown

    private func teardown() {
        generation += 1
        task?.cancel()
        task = nil
        loopRunning = false
        attempting = false
        let t = tunnel
        let d = demoServer
        tunnel = nil
        demoServer = nil
        t?.onDrop = nil
        webHost?.tearDown()
        webHost = nil
        state = .idle
        pendingTrust = nil
        if t != nil || d != nil {
            let prev = stopTask
            stopTask = Task {
                await prev?.value
                await t?.stop()
                await d?.stop()
            }
        }
    }
}
