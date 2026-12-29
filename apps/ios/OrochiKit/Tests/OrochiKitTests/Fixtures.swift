import Foundation
import NIOCore
import NIOHTTP1
import NIOPosix
import NIOSSH
@testable import OrochiKit

/// In-memory `DeviceKeyStorage`.
final class MemoryStorage: DeviceKeyStorage, @unchecked Sendable {
    private let lock = NSLock()
    private var data: Data?
    init(_ data: Data? = nil) { self.data = data }
    func load() throws -> Data? { lock.lock(); defer { lock.unlock() }; return data }
    func save(_ d: Data) throws { lock.lock(); defer { lock.unlock() }; data = d }
    func delete() throws { lock.lock(); defer { lock.unlock() }; data = nil }
}

func softwareKey() throws -> DeviceKey {
    try DeviceKeyStore.loadOrCreate(storage: MemoryStorage(), allowSecureEnclave: false)
}

// MARK: - Tiny HTTP target (stands in for the orochi daemon)

final class HTTPTarget: @unchecked Sendable {
    let channel: Channel
    var port: Int { channel.localAddress?.port ?? 0 }
    private let recorder = Recorder()
    /// The Connection header of each request received, in order (nil = absent).
    var connectionHeaders: [String?] { recorder.all() }

    final class Recorder: @unchecked Sendable {
        private let lock = NSLock()
        private var values: [String?] = []
        func add(_ v: String?) { lock.lock(); values.append(v); lock.unlock() }
        func all() -> [String?] { lock.lock(); defer { lock.unlock() }; return values }
    }

    init(healthStatus: HTTPResponseStatus = .ok) throws {
        let recorder = self.recorder
        channel = try ServerBootstrap(group: MultiThreadedEventLoopGroup.singleton)
            .serverChannelOption(ChannelOptions.socketOption(.so_reuseaddr), value: 1)
            .childChannelInitializer { ch in
                ch.pipeline.configureHTTPServerPipeline().flatMapThrowing {
                    try ch.pipeline.syncOperations.addHandler(EchoHandler(healthStatus: healthStatus, recorder: recorder))
                }
            }.bind(host: "127.0.0.1", port: 0).wait()
    }

    func stop() { try? channel.close().wait() }

    final class EchoHandler: ChannelInboundHandler {
        typealias InboundIn = HTTPServerRequestPart
        typealias OutboundOut = HTTPServerResponsePart
        let healthStatus: HTTPResponseStatus
        var head: HTTPRequestHead?
        var received = 0
        var sum: UInt64 = 0
        let recorder: Recorder
        init(healthStatus: HTTPResponseStatus, recorder: Recorder) { self.healthStatus = healthStatus; self.recorder = recorder }

        func channelRead(context: ChannelHandlerContext, data: NIOAny) {
            switch unwrapInboundIn(data) {
            case .head(let h): head = h; received = 0; sum = 0; recorder.add(h.headers["Connection"].first)
            case .body(let b):
                received += b.readableBytes
                for byte in b.readableBytesView { sum = sum &* 31 &+ UInt64(byte) }
            case .end:
                guard let h = head else { return }
                let isHealth = h.uri == "/api/health"
                let body = isHealth ? "ok" : "echo:\(h.uri)"
                var headers = HTTPHeaders()
                headers.add(name: "Content-Length", value: String(body.utf8.count))
                headers.add(name: "X-Body", value: "\(received):\(sum)")
                context.write(wrapOutboundOut(.head(.init(version: h.version, status: isHealth ? healthStatus : .ok, headers: headers))), promise: nil)
                context.write(wrapOutboundOut(.body(.byteBuffer(context.channel.allocator.buffer(string: body)))), promise: nil)
                context.writeAndFlush(wrapOutboundOut(.end(nil)), promise: nil)
            }
        }
    }
}

// MARK: - In-process SSH server

final class FixtureAuthDelegate: NIOSSHServerUserAuthenticationDelegate {
    let allowed: NIOSSHPublicKey
    init(allowed: NIOSSHPublicKey) { self.allowed = allowed }
    var supportedAuthenticationMethods: NIOSSHAvailableUserAuthenticationMethods { .publicKey }
    func requestReceived(
        request: NIOSSHUserAuthenticationRequest, responsePromise: EventLoopPromise<NIOSSHUserAuthenticationOutcome>
    ) {
        if case .publicKey(let pk) = request.request, pk.publicKey == allowed {
            responsePromise.succeed(.success)
        } else {
            responsePromise.succeed(.failure)
        }
    }
}

/// Answers an exec request with canned output and an exit status.
final class FixtureExecHandler: ChannelInboundHandler {
    typealias InboundIn = SSHChannelData
    typealias OutboundOut = SSHChannelData
    let stdout: String
    let stderr: String
    let exitStatus: Int
    init(stdout: String, stderr: String, exitStatus: Int) {
        self.stdout = stdout; self.stderr = stderr; self.exitStatus = exitStatus
    }

    func handlerAdded(context: ChannelHandlerContext) {
        _ = context.channel.setOption(ChannelOptions.allowRemoteHalfClosure, value: true)
    }

    func userInboundEventTriggered(context: ChannelHandlerContext, event: Any) {
        guard event is SSHChannelRequestEvent.ExecRequest else { return }
        if !stdout.isEmpty {
            context.write(wrapOutboundOut(SSHChannelData(type: .channel, data: .byteBuffer(context.channel.allocator.buffer(string: stdout)))), promise: nil)
        }
        if !stderr.isEmpty {
            context.write(wrapOutboundOut(SSHChannelData(type: .stdErr, data: .byteBuffer(context.channel.allocator.buffer(string: stderr)))), promise: nil)
        }
        context.flush()
        let loopBound = NIOLoopBound(context, eventLoop: context.eventLoop)
        context.triggerUserOutboundEvent(SSHChannelRequestEvent.ExitStatus(exitStatus: exitStatus)).whenComplete { _ in
            loopBound.value.close(promise: nil)
        }
    }
}

final class SSHFixture: @unchecked Sendable {
    let channel: Channel
    let hostKey = NIOSSHPrivateKey(ed25519Key: .init())
    var port: Int { channel.localAddress?.port ?? 0 }
    var hostKeyOpenSSH: String { String(openSSHPublicKey: hostKey.publicKey) }
    private let lock = NSLock()
    private var accepted: [Channel] = []

    /// `forwardDelay`: how long a forward takes to open (a real host is a round trip or more away).
    init(authorized: DeviceKey, stdout: String = "", stderr: String = "", exitStatus: Int = 0, forwardDelay: TimeAmount = .zero) throws {
        let hostKey = self.hostKey
        let allowed = authorized.nioKey.publicKey
        let box = Box()
        channel = try ServerBootstrap(group: MultiThreadedEventLoopGroup.singleton)
            .serverChannelOption(ChannelOptions.socketOption(.so_reuseaddr), value: 1)
            .childChannelInitializer { ch in
                box.add(ch)
                return ch.eventLoop.makeCompletedFuture {
                    try ch.pipeline.syncOperations.addHandlers([
                        NIOSSHHandler(
                            role: .server(.init(hostKeys: [hostKey], userAuthDelegate: FixtureAuthDelegate(allowed: allowed))),
                            allocator: ch.allocator,
                            inboundChildChannelInitializer: { child, type in
                                SSHFixture.initChild(
                                    child, type, stdout: stdout, stderr: stderr, exitStatus: exitStatus, forwardDelay: forwardDelay)
                            })
                    ])
                }
            }.bind(host: "127.0.0.1", port: 0).wait()
        self.box = box
    }

    private let box: Box
    private final class Box: @unchecked Sendable {
        let lock = NSLock()
        var channels: [Channel] = []
        func add(_ c: Channel) { lock.lock(); channels.append(c); lock.unlock() }
        func all() -> [Channel] { lock.lock(); defer { lock.unlock() }; return channels }
    }

    /// Abruptly close every accepted SSH connection.
    func dropConnections() {
        for c in box.all() { try? c.close().wait() }
    }

    func stop() {
        dropConnections()
        try? channel.close().wait()
    }

    static func initChild(
        _ child: Channel, _ type: SSHChannelType, stdout: String, stderr: String, exitStatus: Int, forwardDelay: TimeAmount
    ) -> EventLoopFuture<Void> {
        switch type {
        case .session:
            return child.eventLoop.makeCompletedFuture {
                try child.pipeline.syncOperations.addHandler(
                    FixtureExecHandler(stdout: stdout, stderr: stderr, exitStatus: exitStatus))
            }
        case .directTCPIP(let target):
            let (ours, theirs) = GlueHandler.matchedPair()
            let bound = NIOLoopBound(theirs, eventLoop: child.eventLoop)
            return child.eventLoop.makeCompletedFuture {
                try child.pipeline.syncOperations.addHandler(SSHDataCodec())
                try child.pipeline.syncOperations.addHandler(ours)
            }.flatMap {
                child.eventLoop.scheduleTask(in: forwardDelay) {}.futureResult
            }.flatMap {
                ClientBootstrap(group: child.eventLoop)
                    .channelOption(ChannelOptions.allowRemoteHalfClosure, value: true)
                    .connect(host: target.targetHost, port: target.targetPort)
                    .flatMap { out in
                        out.eventLoop.makeCompletedFuture { try out.pipeline.syncOperations.addHandler(bound.value) }
                    }
            }
        case .forwardedTCPIP:
            return child.eventLoop.makeFailedFuture(SSHDataError.invalidChannelType)
        }
    }
}

/// A loopback port nothing listens on.
func freePort() throws -> Int {
    let ch = try ServerBootstrap(group: MultiThreadedEventLoopGroup.singleton).bind(host: "127.0.0.1", port: 0).wait()
    let port = ch.localAddress?.port ?? 0
    try ch.close().wait()
    return port
}
