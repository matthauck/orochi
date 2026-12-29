import Foundation
import NIOCore
import NIOPosix
import NIOSSH

// MARK: - Types

/// One step of a connect, like the CLI's `progress` lines.
public struct TunnelProgress: Sendable, Equatable {
    public let step: Int
    public let steps: Int
    public let text: String
}

/// A live tunnel: the daemon is at `url` (http://127.0.0.1:<profile.localPort>), `token` is its
/// bearer token, `hostKey` the key the host presented (OpenSSH format).
public struct TunnelEndpoint: Sendable, Equatable {
    public let url: URL
    public let token: String
    public let hostKey: String
}

// MARK: - SSHTunnel

/// SSH connection to one host profile: verifies the host key against `profile.trustedHostKey`,
/// logs in with the device key, runs the token command, then serves `127.0.0.1:<localPort>` in
/// this process, forwarding each accepted connection over a `direct-tcpip` channel to
/// `127.0.0.1:<daemonPort>` on the host, and checks `GET /api/health` through it.
/// All failures are `TunnelError`.
public final class SSHTunnel: @unchecked Sendable {
    private let profile: HostProfile
    private let key: DeviceKey
    private let localPort: Int
    private let webRoot: URL?

    private struct Connection {
        let parent: Channel
        let listener: Channel
    }

    private let lock = NSLock()
    private var generation = 0
    private var connection: Connection?
    private var _onDrop: (@Sendable (TunnelError) -> Void)?

    private static let stepTimeout: Int64 = 15
    /// Most connections the local listener holds at once; more are closed as they arrive. The
    /// web client uses a handful, and every app on the device can reach the port.
    var maxConnections = 128
    /// How long a connection may take to send its request head (web root only).
    var headTimeout: TimeAmount = .seconds(60)
    private static let steps = 4

    /// `webRoot`: a directory holding the web client (index.html, assets). When set, the local
    /// port serves it (SPA fallback) and only `/api` and `/api/*` go through the tunnel; when nil,
    /// every connection is forwarded raw to the daemon (which then serves its own web client).
    public init(profile: HostProfile, key: DeviceKey, webRoot: URL? = nil) {
        self.profile = profile
        self.key = key
        self.localPort = profile.localPort
        self.webRoot = Self.normalized(webRoot)
    }

    /// Test hook: listen on another local port (0 = any free port).
    init(profile: HostProfile, key: DeviceKey, localPort: Int, webRoot: URL? = nil) {
        self.profile = profile
        self.key = key
        self.localPort = localPort
        self.webRoot = Self.normalized(webRoot)
    }

    private static func normalized(_ url: URL?) -> URL? {
        url?.standardizedFileURL.resolvingSymlinksInPath()
    }

    /// Called (on any thread) once when an established connection drops, not after `stop()`.
    public var onDrop: (@Sendable (TunnelError) -> Void)? {
        get { locked { _onDrop } }
        set { locked { _onDrop = newValue } }
    }

    /// True while the SSH connection is up.
    public var isConnected: Bool {
        locked { connection }?.parent.isActive ?? false
    }

    /// Close the listener, all forwarded connections and the SSH connection.
    public func stop() async {
        let old: Connection? = locked {
            generation += 1
            let c = connection
            connection = nil
            return c
        }
        await Self.close(old)
    }

    /// Connect (steps: connect + host key, sign in, read token, open local port + health check).
    /// Calling it again after `stop()` or a drop reconnects.
    public func start(progress: @escaping @Sendable (TunnelProgress) -> Void = { _ in }) async throws -> TunnelEndpoint {
        await stop()
        let gen = locked { generation }
        let host = profile.host
        func report(_ n: Int, _ text: String) { progress(TunnelProgress(step: n, steps: Self.steps, text: text)) }

        let box = FailureBox()
        let loop = MultiThreadedEventLoopGroup.singleton.next()
        var parent: Channel?
        var listener: Channel?
        let authenticated = loop.makePromise(of: Void.self)
        defer { authenticated.fail(TunnelError.closed) }  // no-op once completed; avoids a leaked promise
        do {
            // 1. TCP + SSH key exchange + host key check.
            report(1, "Opening the SSH connection")
            let hostKeyDelegate = PinnedHostKeyDelegate(trusted: profile.trustedHostKey, box: box)
            let p = try await connect(loop: loop, hostKeyDelegate: hostKeyDelegate, authenticated: authenticated, box: box)
            parent = p

            // 2. User auth.
            report(2, "Signing in with the device key")
            try await Self.withTimeout(authenticated.futureResult, loop: loop, "Signing in to \(host)").get()
            try checkCurrent(gen)

            // 3. Token.
            report(3, "Reading the daemon's token")
            let token = try await readToken(parent: p, loop: loop)
            try checkCurrent(gen)

            // 4. Local listener and health check.
            report(4, "Checking the daemon")
            let l = try await listen(parent: p, loop: loop)
            listener = l
            let port = l.localAddress?.port ?? localPort
            guard let url = URL(string: "http://127.0.0.1:\(port)") else {
                throw TunnelError.bindFailed(port: port, detail: "bad URL")
            }
            try await checkHealth(url)

            let conn = Connection(parent: p, listener: l)
            let superseded: Bool = locked {
                if generation != gen { return true }
                connection = conn
                return false
            }
            if superseded { throw TunnelError.closed }
            p.closeFuture.whenComplete { [weak self] _ in self?.parentClosed(gen: gen, box: box) }
            return TunnelEndpoint(url: url, token: token, hostKey: hostKeyDelegate.presented ?? "")
        } catch {
            await Self.close(Connection?.none, parent: parent, listener: listener)
            throw Self.mapped(error, box: box)
        }
    }

    /// Run the token command again over the live SSH connection and return the new token (the
    /// daemon forgot the old one, e.g. after a restart). Throws `.closed` when not connected.
    public func refreshToken() async throws -> String {
        guard let parent = locked({ connection })?.parent, parent.isActive else { throw TunnelError.closed }
        return try await readToken(parent: parent, loop: parent.eventLoop)
    }

    // MARK: Steps

    private func connect(
        loop: EventLoop, hostKeyDelegate: PinnedHostKeyDelegate, authenticated: EventLoopPromise<Void>, box: FailureBox
    ) async throws -> Channel {
        let user = profile.user
        let nioKey = key.nioKey
        var bootstrap = ClientBootstrap(group: loop)
            .connectTimeout(.seconds(10))
            .channelOption(ChannelOptions.socketOption(.so_keepalive), value: 1)
            .channelOption(ChannelOptions.socket(SocketOptionLevel(IPPROTO_TCP), TCP_NODELAY), value: 1)
            .channelInitializer { channel in
                channel.eventLoop.makeCompletedFuture {
                    let ssh = NIOSSHHandler(
                        role: .client(
                            .init(
                                userAuthDelegate: DeviceKeyAuthDelegate(username: user, key: nioKey, box: box),
                                serverAuthDelegate: hostKeyDelegate)),
                        allocator: channel.allocator,
                        inboundChildChannelInitializer: nil)
                    let sync = channel.pipeline.syncOperations
                    try sync.addHandler(ssh)
                    try sync.addHandler(HandshakeHandler(authenticated: authenticated, box: box))
                }
            }
        #if canImport(Darwin)
        // Detect a dead path (the phone changed network, the host slept) within about a minute.
        bootstrap = bootstrap.channelOption(ChannelOptions.socket(SocketOptionLevel(IPPROTO_TCP), TCP_KEEPALIVE), value: 20)
        #endif
        let channel: Channel
        do {
            channel = try await bootstrap.connect(host: profile.host, port: profile.port).get()
        } catch {
            if error is ChannelError, "\(error)".contains("connectTimeout") {
                throw TunnelError.timedOut("Connecting to \(profile.host):\(profile.port) timed out")
            }
            throw TunnelError.connectFailed("\(profile.host):\(profile.port): \(Self.describe(error))")
        }
        return channel
    }

    private func readToken(parent: Channel, loop: EventLoop) async throws -> String {
        let command = profile.effectiveTokenCommand
        let resultPromise = loop.makePromise(of: ExecResult.self)
        let channelFuture: EventLoopFuture<Channel> = parent.eventLoop.flatSubmit {
            do {
                let ssh = try parent.pipeline.syncOperations.handler(type: NIOSSHHandler.self)
                let created = parent.eventLoop.makePromise(of: Channel.self)
                ssh.createChannel(created, channelType: .session) { child, type in
                    guard type == .session else { return child.eventLoop.makeFailedFuture(SSHDataError.invalidChannelType) }
                    return child.eventLoop.makeCompletedFuture {
                        try child.pipeline.syncOperations.addHandler(
                            ExecCollectorHandler(command: command, result: resultPromise))
                    }
                }
                return created.futureResult
            } catch {
                return parent.eventLoop.makeFailedFuture(error)
            }
        }
        let what = "Reading the token on \(profile.host)"
        defer { resultPromise.fail(TunnelError.closed) }  // no-op once completed
        let result: ExecResult
        do {
            _ = try await Self.withTimeout(channelFuture, loop: loop, what).get()
            result = try await Self.withTimeout(resultPromise.futureResult, loop: loop, what).get()
        } catch let e as TunnelError {
            throw e
        } catch {
            throw TunnelError.tokenFailed(exitStatus: nil, output: Self.describe(error))
        }
        let output = Self.clip([result.stderr, result.stdout].map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }.joined(separator: "\n"))
        guard result.exitStatus == 0 else {
            throw TunnelError.tokenFailed(exitStatus: result.exitStatus, output: output)
        }
        guard let token = parseToken(result.stdout) else {
            throw TunnelError.tokenFailed(exitStatus: 0, output: output)
        }
        return token
    }

    private func listen(parent: Channel, loop: EventLoop) async throws -> Channel {
        let daemonPort = profile.daemonPort
        let webRoot = self.webRoot
        let headTimeout = self.headTimeout
        let slots = ConnectionSlots(limit: maxConnections)
        let bootstrap = ServerBootstrap(group: loop, childGroup: loop)
            .serverChannelOption(ChannelOptions.socketOption(.so_reuseaddr), value: 1)
            .childChannelOption(ChannelOptions.allowRemoteHalfClosure, value: true)
            .childChannelInitializer { inbound in
                // A failed initializer closes the connection.
                guard slots.take() else {
                    return inbound.eventLoop.makeFailedFuture(TunnelError.closed)
                }
                inbound.closeFuture.whenComplete { _ in slots.release() }
                let open: () -> EventLoopFuture<Channel> = {
                    Self.openForward(parent: parent, inbound: inbound, daemonPort: daemonPort)
                }
                guard let webRoot else {
                    // Hold the accepted connection back until the SSH channel is open (so no
                    // bytes are dropped); if the host refuses the forward, it is closed.
                    return open().map { _ in }
                }
                return inbound.eventLoop.makeCompletedFuture {
                    try inbound.pipeline.syncOperations.addHandler(
                        RouteSniffer(
                            headTimeout: headTimeout,
                            openAPI: open,
                            installWeb: { channel in
                                channel.pipeline.configureHTTPServerPipeline().flatMapThrowing {
                                    try channel.pipeline.syncOperations.addHandler(
                                        StaticFileHandler(root: webRoot, alwaysClose: true))
                                }
                            }))
                }
            }
        do {
            return try await bootstrap.bind(host: "127.0.0.1", port: localPort).get()
        } catch {
            throw TunnelError.bindFailed(port: localPort, detail: Self.describe(error))
        }
    }

    /// Opens a `direct-tcpip` channel to the daemon and glues it to `inbound` (the glue's inbound
    /// half goes at the end of `inbound`'s pipeline). Succeeds with the SSH child channel.
    private static func openForward(parent: Channel, inbound: Channel, daemonPort: Int) -> EventLoopFuture<Channel> {
        do {
            let ssh = try parent.pipeline.syncOperations.handler(type: NIOSSHHandler.self)
            let fallback = try SocketAddress(ipAddress: "127.0.0.1", port: 0)
            let origin = inbound.remoteAddress ?? fallback
            let created = inbound.eventLoop.makePromise(of: Channel.self)
            let target = SSHChannelType.DirectTCPIP(
                targetHost: "127.0.0.1", targetPort: daemonPort, originatorAddress: origin)
            ssh.createChannel(created, channelType: .directTCPIP(target)) { child, type in
                guard case .directTCPIP = type else {
                    return child.eventLoop.makeFailedFuture(SSHDataError.invalidChannelType)
                }
                return child.eventLoop.makeCompletedFuture {
                    let (ours, theirs) = GlueHandler.matchedPair()
                    let sync = child.pipeline.syncOperations
                    try sync.addHandler(SSHDataCodec())
                    try sync.addHandler(ours)
                    try sync.addHandler(CloseOnErrorHandler())
                    let inSync = inbound.pipeline.syncOperations
                    try inSync.addHandler(theirs)
                    try inSync.addHandler(CloseOnErrorHandler())
                }
            }
            return created.futureResult
        } catch {
            return inbound.eventLoop.makeFailedFuture(error)
        }
    }

    private func checkHealth(_ base: URL) async throws {
        let config = URLSessionConfiguration.ephemeral
        config.timeoutIntervalForRequest = 8
        config.timeoutIntervalForResource = TimeInterval(Self.stepTimeout)
        config.connectionProxyDictionary = [:]
        config.requestCachePolicy = .reloadIgnoringLocalCacheData
        let session = URLSession(configuration: config)
        defer { session.invalidateAndCancel() }
        let url = base.appendingPathComponent("api/health")
        do {
            let (_, response) = try await session.data(from: url)
            guard let http = response as? HTTPURLResponse else { throw TunnelError.daemonUnreachable("no HTTP response") }
            guard http.statusCode == 200 else {
                throw TunnelError.daemonUnreachable("GET /api/health returned HTTP \(http.statusCode)")
            }
        } catch let e as TunnelError {
            throw e
        } catch {
            throw TunnelError.daemonUnreachable(
                "GET /api/health on 127.0.0.1:\(profile.daemonPort) of \(profile.host) failed: \(error.localizedDescription)")
        }
    }

    // MARK: Lifecycle

    private func parentClosed(gen: Int, box: FailureBox) {
        let (conn, handler): (Connection?, (@Sendable (TunnelError) -> Void)?) = locked {
            guard generation == gen, let c = connection else { return (nil, nil) }
            connection = nil
            return (c, _onDrop)
        }
        guard let conn else { return }
        conn.listener.close(promise: nil)
        handler?(box.error ?? .closed)
    }

    private func checkCurrent(_ gen: Int) throws {
        if locked({ generation }) != gen { throw TunnelError.closed }
    }

    private func locked<T>(_ body: () -> T) -> T {
        lock.lock()
        defer { lock.unlock() }
        return body()
    }

    private static func close(_ c: Connection?, parent: Channel? = nil, listener: Channel? = nil) async {
        for ch in [c?.listener, listener, c?.parent, parent].compactMap({ $0 }) {
            try? await ch.close().get()
        }
    }

    // MARK: Helpers

    /// Fails with `.timedOut` if `future` is not done in `stepTimeout` seconds.
    private static func withTimeout<T: Sendable>(
        _ future: EventLoopFuture<T>, loop: EventLoop, _ what: String
    ) -> EventLoopFuture<T> {
        let promise = loop.makePromise(of: T.self)
        let task = loop.scheduleTask(in: .seconds(stepTimeout)) {
            promise.fail(TunnelError.timedOut("\(what) took longer than \(stepTimeout)s"))
        }
        future.hop(to: loop).whenComplete { result in
            task.cancel()
            promise.completeWith(result)
        }
        return promise.futureResult
    }

    private static func mapped(_ error: Error, box: FailureBox) -> TunnelError {
        if let e = box.error { return e }
        if let e = error as? TunnelError { return e }
        if error is CancellationError { return .closed }
        return .connectFailed(describe(error))
    }

    private static func describe(_ error: Error) -> String {
        if let e = error as? IOError { return "\(e.description)" }
        return "\(error)"
    }

    /// Trimmed and capped at 2 KB.
    private static func clip(_ s: String) -> String {
        let t = s.trimmingCharacters(in: .whitespacesAndNewlines)
        return t.utf8.count <= 2048 ? t : String(decoding: t.utf8.prefix(2048), as: UTF8.self) + "..."
    }
}

/// The listener's connection count.
private final class ConnectionSlots: @unchecked Sendable {
    private let lock = NSLock()
    private let limit: Int
    private var used = 0

    init(limit: Int) { self.limit = limit }

    func take() -> Bool {
        lock.lock()
        defer { lock.unlock() }
        guard used < limit else { return false }
        used += 1
        return true
    }

    func release() {
        lock.lock()
        defer { lock.unlock() }
        used -= 1
    }
}
