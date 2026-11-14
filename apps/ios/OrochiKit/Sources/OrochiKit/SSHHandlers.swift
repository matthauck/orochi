// GlueHandler and the data codec are adapted from swift-nio-ssh's NIOSSHClient example
// (Copyright (c) 2020 Apple Inc. and the SwiftNIO project authors; Apache License v2.0).
import Foundation
import NIOCore
import NIOSSH

/// Records the specific `TunnelError` a delegate raised, so the caller sees it rather than the
/// generic channel error NIO surfaces when the handshake is aborted.
final class FailureBox: @unchecked Sendable {
    private let lock = NSLock()
    private var _error: TunnelError?

    var error: TunnelError? {
        lock.lock()
        defer { lock.unlock() }
        return _error
    }

    func set(_ e: TunnelError) {
        lock.lock()
        defer { lock.unlock() }
        if _error == nil { _error = e }
    }
}

enum SSHDataError: Error { case invalidData, invalidChannelType }

// MARK: - Host key and user auth

/// `type base64` of an OpenSSH public key line, dropping the comment.
func normalizedHostKey(_ s: String) -> String {
    s.split(whereSeparator: \.isWhitespace).prefix(2).joined(separator: " ")
}

final class PinnedHostKeyDelegate: NIOSSHClientServerAuthenticationDelegate, @unchecked Sendable {
    private let trusted: String?
    private let box: FailureBox
    /// The key the host presented, once seen (read after the handshake).
    private let lock = NSLock()
    private var _presented: String?

    var presented: String? {
        lock.lock()
        defer { lock.unlock() }
        return _presented
    }

    init(trusted: String?, box: FailureBox) {
        self.trusted = trusted
        self.box = box
    }

    func validateHostKey(hostKey: NIOSSHPublicKey, validationCompletePromise: EventLoopPromise<Void>) {
        let presented = String(openSSHPublicKey: hostKey)
        lock.lock()
        _presented = presented
        lock.unlock()
        guard let trusted, !normalizedHostKey(trusted).isEmpty else {
            let e = TunnelError.unknownHostKey(presented: presented)
            box.set(e)
            validationCompletePromise.fail(e)
            return
        }
        if normalizedHostKey(trusted) == normalizedHostKey(presented) {
            validationCompletePromise.succeed(())
        } else {
            let e = TunnelError.hostKeyChanged(trusted: trusted, presented: presented)
            box.set(e)
            validationCompletePromise.fail(e)
        }
    }
}

/// Offers the device key once; a second request means the server refused it.
final class DeviceKeyAuthDelegate: NIOSSHClientUserAuthenticationDelegate, @unchecked Sendable {
    private let username: String
    private let key: NIOSSHPrivateKey
    private let box: FailureBox
    private var offered = false

    init(username: String, key: NIOSSHPrivateKey, box: FailureBox) {
        self.username = username
        self.key = key
        self.box = box
    }

    func nextAuthenticationType(
        availableMethods: NIOSSHAvailableUserAuthenticationMethods,
        nextChallengePromise: EventLoopPromise<NIOSSHUserAuthenticationOffer?>
    ) {
        if !offered && availableMethods.contains(.publicKey) {
            offered = true
            nextChallengePromise.succeed(
                NIOSSHUserAuthenticationOffer(
                    username: username, serviceName: "ssh-connection",
                    offer: .privateKey(.init(privateKey: key))))
        } else {
            box.set(.authRejected)
            nextChallengePromise.fail(TunnelError.authRejected)
        }
    }
}

// MARK: - Parent channel

/// Completes `authenticated` when the SSH login succeeds, fails it if the connection dies first.
final class HandshakeHandler: ChannelInboundHandler {
    typealias InboundIn = Any
    private let authenticated: EventLoopPromise<Void>
    private let box: FailureBox
    private var done = false

    init(authenticated: EventLoopPromise<Void>, box: FailureBox) {
        self.authenticated = authenticated
        self.box = box
    }

    func userInboundEventTriggered(context: ChannelHandlerContext, event: Any) {
        if event is UserAuthSuccessEvent, !done {
            done = true
            authenticated.succeed(())
        }
        context.fireUserInboundEventTriggered(event)
    }

    func errorCaught(context: ChannelHandlerContext, error: Error) {
        fail(box.error ?? (error as? TunnelError) ?? .connectFailed("\(error)"))
        context.close(promise: nil)
    }

    func channelInactive(context: ChannelHandlerContext) {
        fail(box.error ?? .connectFailed("the host closed the connection during sign-in"))
        context.fireChannelInactive()
    }

    private func fail(_ e: TunnelError) {
        guard !done else { return }
        done = true
        authenticated.fail(e)
    }
}

// MARK: - Session (exec)

struct ExecResult: Sendable {
    var exitStatus: Int?
    var stdout: String
    var stderr: String
}

/// Runs one command on a session channel and collects its output and exit status.
final class ExecCollectorHandler: ChannelDuplexHandler {
    typealias InboundIn = SSHChannelData
    typealias OutboundIn = Never
    typealias OutboundOut = SSHChannelData

    private let command: String
    private var result: EventLoopPromise<ExecResult>?
    private var exitStatus: Int?
    private var stdout = ByteBuffer()
    private var stderr = ByteBuffer()
    private static let cap = 64 * 1024

    init(command: String, result: EventLoopPromise<ExecResult>) {
        self.command = command
        self.result = result
    }

    func handlerAdded(context: ChannelHandlerContext) {
        context.channel.setOption(ChannelOptions.allowRemoteHalfClosure, value: true)
            .assumeIsolated().whenFailure { context.fireErrorCaught($0) }
    }

    func channelActive(context: ChannelHandlerContext) {
        let request = SSHChannelRequestEvent.ExecRequest(command: command, wantReply: false)
        context.triggerUserOutboundEvent(request).assumeIsolated().whenFailure { _ in
            context.close(promise: nil)
        }
        context.fireChannelActive()
    }

    func userInboundEventTriggered(context: ChannelHandlerContext, event: Any) {
        if let e = event as? SSHChannelRequestEvent.ExitStatus {
            exitStatus = e.exitStatus
        } else {
            context.fireUserInboundEventTriggered(event)
        }
    }

    func channelRead(context: ChannelHandlerContext, data: NIOAny) {
        let d = unwrapInboundIn(data)
        guard case .byteBuffer(var bytes) = d.data else { return }
        switch d.type {
        case .channel:
            if stdout.readableBytes < Self.cap { stdout.writeBuffer(&bytes) }
        case .stdErr:
            if stderr.readableBytes < Self.cap { stderr.writeBuffer(&bytes) }
        default:
            break
        }
    }

    func channelInactive(context: ChannelHandlerContext) {
        finish()
        context.fireChannelInactive()
    }

    func errorCaught(context: ChannelHandlerContext, error: Error) {
        context.close(promise: nil)
    }

    func handlerRemoved(context: ChannelHandlerContext) { finish() }

    private func finish() {
        guard let p = result else { return }
        result = nil
        p.succeed(
            ExecResult(
                exitStatus: exitStatus,
                stdout: String(decoding: stdout.readableBytesView, as: UTF8.self),
                stderr: String(decoding: stderr.readableBytesView, as: UTF8.self)))
    }
}

// MARK: - Forwarding

/// Wraps raw bytes into `SSHChannelData` and back, for a `direct-tcpip` channel.
final class SSHDataCodec: ChannelDuplexHandler {
    typealias InboundIn = SSHChannelData
    typealias InboundOut = ByteBuffer
    typealias OutboundIn = ByteBuffer
    typealias OutboundOut = SSHChannelData

    func handlerAdded(context: ChannelHandlerContext) {
        context.channel.setOption(ChannelOptions.allowRemoteHalfClosure, value: true)
            .assumeIsolated().whenFailure { context.fireErrorCaught($0) }
    }

    func channelRead(context: ChannelHandlerContext, data: NIOAny) {
        let d = unwrapInboundIn(data)
        guard case .channel = d.type, case .byteBuffer(let buffer) = d.data else {
            context.fireErrorCaught(SSHDataError.invalidData)
            return
        }
        context.fireChannelRead(wrapInboundOut(buffer))
    }

    func write(context: ChannelHandlerContext, data: NIOAny, promise: EventLoopPromise<Void>?) {
        let buffer = unwrapOutboundIn(data)
        context.write(wrapOutboundOut(SSHChannelData(type: .channel, data: .byteBuffer(buffer))), promise: promise)
    }
}

/// Closes the channel on any error that reaches the end of the pipeline.
final class CloseOnErrorHandler: ChannelInboundHandler {
    typealias InboundIn = Any
    func errorCaught(context: ChannelHandlerContext, error: Error) {
        context.close(promise: nil)
    }
}

/// Copies bytes between two channels with backpressure; closing or half-closing either side
/// closes or half-closes the other.
final class GlueHandler {
    private var partner: GlueHandler?
    private var context: ChannelHandlerContext?
    private var pendingRead = false

    private init() {}

    static func matchedPair() -> (GlueHandler, GlueHandler) {
        let first = GlueHandler()
        let second = GlueHandler()
        first.partner = second
        second.partner = first
        return (first, second)
    }

    private func partnerWrite(_ data: NIOAny) { context?.write(data, promise: nil) }
    private func partnerFlush() { context?.flush() }
    private func partnerWriteEOF() { context?.close(mode: .output, promise: nil) }
    private func partnerCloseFull() { context?.close(promise: nil) }
    private func partnerBecameWritable() {
        if pendingRead {
            pendingRead = false
            context?.read()
        }
    }
    private var partnerWritable: Bool { context?.channel.isWritable ?? false }
}

extension GlueHandler: ChannelDuplexHandler {
    typealias InboundIn = NIOAny
    typealias OutboundIn = NIOAny
    typealias OutboundOut = NIOAny

    func handlerAdded(context: ChannelHandlerContext) {
        self.context = context
        if context.channel.isWritable { partner?.partnerBecameWritable() }
    }

    func handlerRemoved(context: ChannelHandlerContext) {
        self.context = nil
        partner = nil
    }

    func channelRead(context: ChannelHandlerContext, data: NIOAny) { partner?.partnerWrite(data) }
    func channelReadComplete(context: ChannelHandlerContext) { partner?.partnerFlush() }
    func channelInactive(context: ChannelHandlerContext) { partner?.partnerCloseFull() }

    func userInboundEventTriggered(context: ChannelHandlerContext, event: Any) {
        if let event = event as? ChannelEvent, case .inputClosed = event { partner?.partnerWriteEOF() }
    }

    func errorCaught(context: ChannelHandlerContext, error: Error) { partner?.partnerCloseFull() }

    func channelWritabilityChanged(context: ChannelHandlerContext) {
        if context.channel.isWritable { partner?.partnerBecameWritable() }
    }

    func read(context: ChannelHandlerContext) {
        if let partner, partner.partnerWritable {
            context.read()
        } else {
            pendingRead = true
        }
    }
}
