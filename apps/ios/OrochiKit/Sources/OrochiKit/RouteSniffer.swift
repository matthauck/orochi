import Foundation
import NIOCore
import NIOHTTP1

/// First handler on a connection accepted by the tunnel's listener when a web root is set.
/// Buffers the inbound bytes up to the end of the first HTTP request head, then routes the
/// connection by the request path:
///
/// - `/api` and `/api/*`: opens the SSH forward (its glue is added behind this handler), rewrites
///   the head to `Connection: close` unless it is an upgrade request (the event stream's
///   WebSocket), and replays the buffered bytes. From then on this handler is a pass-through.
/// - anything else: installs the HTTP server pipeline and the static file handler behind this
///   handler and replays the buffered bytes; the static handler answers with `Connection: close`
///   and closes, so the next request arrives on a new connection and is routed again.
///
/// While the forward is being opened the socket is not read, so a large upload waits in the
/// sender (TCP backpressure) rather than here. The few bytes of a read already under way are
/// appended to the buffer and replayed with the head, so nothing is lost or reordered. A
/// half-close seen meanwhile is replayed after.
///
/// A connection that has not sent a whole head within `headTimeout` is closed.
final class RouteSniffer: ChannelDuplexHandler {
    typealias InboundIn = ByteBuffer
    typealias InboundOut = ByteBuffer
    typealias OutboundIn = ByteBuffer
    typealias OutboundOut = ByteBuffer

    static let maxHead = 64 * 1024

    private enum State { case sniffing, deciding, passthrough, closed }

    private var state = State.sniffing
    private var buffer = ByteBuffer()
    private var sawInputClosed = false
    /// A read asked for while deciding, issued once the bytes have somewhere to go.
    private var heldRead = false
    private let headTimeout: TimeAmount
    private var headDeadline: Scheduled<Void>?
    private let openAPI: () -> EventLoopFuture<Channel>
    private let installWeb: (Channel) -> EventLoopFuture<Void>

    init(
        headTimeout: TimeAmount, openAPI: @escaping () -> EventLoopFuture<Channel>,
        installWeb: @escaping (Channel) -> EventLoopFuture<Void>
    ) {
        self.headTimeout = headTimeout
        self.openAPI = openAPI
        self.installWeb = installWeb
    }

    func handlerAdded(context: ChannelHandlerContext) {
        let bound = NIOLoopBound((self, context), eventLoop: context.eventLoop)
        headDeadline = context.eventLoop.scheduleTask(in: headTimeout) {
            let (sniffer, context) = bound.value
            if sniffer.state == .sniffing { sniffer.abort(context) }
        }
    }

    func handlerRemoved(context: ChannelHandlerContext) {
        headDeadline?.cancel()
        headDeadline = nil
    }

    func channelRead(context: ChannelHandlerContext, data: NIOAny) {
        switch state {
        case .passthrough:
            context.fireChannelRead(data)
        case .closed:
            break
        case .sniffing:
            var incoming = unwrapInboundIn(data)
            buffer.writeBuffer(&incoming)
            guard let headLength = Self.headLength(in: buffer) else {
                if buffer.readableBytes > Self.maxHead { abort(context) }
                return
            }
            if headLength > Self.maxHead { return abort(context) }
            route(context, headLength: headLength)
        case .deciding:
            var incoming = unwrapInboundIn(data)
            buffer.writeBuffer(&incoming)
        }
    }

    func read(context: ChannelHandlerContext) {
        if state == .deciding {
            heldRead = true
        } else {
            context.read()
        }
    }

    func channelReadComplete(context: ChannelHandlerContext) {
        if state == .passthrough { context.fireChannelReadComplete() }
    }

    func channelInactive(context: ChannelHandlerContext) {
        state = .closed
        headDeadline?.cancel()
        context.fireChannelInactive()
    }

    func userInboundEventTriggered(context: ChannelHandlerContext, event: Any) {
        if let e = event as? ChannelEvent, case .inputClosed = e {
            switch state {
            case .sniffing: abort(context)  // half a request head
            case .deciding: sawInputClosed = true
            case .passthrough: context.fireUserInboundEventTriggered(event)
            case .closed: break
            }
        } else {
            context.fireUserInboundEventTriggered(event)
        }
    }

    func errorCaught(context: ChannelHandlerContext, error: Error) {
        state = .closed
        context.close(promise: nil)
    }

    private func abort(_ context: ChannelHandlerContext) {
        state = .closed
        buffer.clear()
        context.close(promise: nil)
    }

    private func route(_ context: ChannelHandlerContext, headLength: Int) {
        state = .deciding
        headDeadline?.cancel()
        let head = buffer.getBytes(at: buffer.readerIndex, length: headLength) ?? []
        let bound = NIOLoopBound(context, eventLoop: context.eventLoop)
        let finish: (Result<Void, Error>) -> Void = { [self] result in
            let ctx = bound.value
            guard state == .deciding else { return }  // the connection closed meanwhile
            switch result {
            case .success: replay(ctx)
            case .failure: abort(ctx)
            }
        }
        if Self.isAPI(requestHead: head) {
            let upgrade = Self.isUpgrade(requestHead: head)
            openAPI().whenComplete { [self] result in
                switch result {
                case .success(let child):
                    if state != .deciding {
                        child.close(promise: nil)
                        return
                    }
                    if !upgrade { rewriteToConnectionClose(headLength: headLength) }
                    finish(.success(()))
                case .failure:
                    finish(.failure(ChannelError.ioOnClosedChannel))
                }
            }
        } else {
            installWeb(context.channel).whenComplete(finish)
        }
    }

    private func replay(_ context: ChannelHandlerContext) {
        state = .passthrough
        let out = buffer
        buffer = ByteBuffer()
        context.fireChannelRead(wrapInboundOut(out))
        context.fireChannelReadComplete()
        if sawInputClosed { context.fireUserInboundEventTriggered(ChannelEvent.inputClosed) }
        if heldRead {
            heldRead = false
            // From the end of the pipeline: the glue behind this handler applies its own backpressure.
            context.channel.read()
        }
    }

    // MARK: Parsing (static, for tests)

    /// Length of the request head including the blank line, if all of it is buffered.
    static func headLength(in buffer: ByteBuffer) -> Int? {
        buffer.readableBytesView.withContiguousStorageIfAvailable { bytes -> Int? in
            guard bytes.count >= 4 else { return nil }
            var i = 0
            while i + 3 < bytes.count {
                if bytes[i] == 13, bytes[i + 1] == 10, bytes[i + 2] == 13, bytes[i + 3] == 10 { return i + 4 }
                i += 1
            }
            return nil
        } ?? nil
    }

    /// The path of the request target, without query or fragment ("" if unparseable).
    static func path(requestHead head: [UInt8]) -> String {
        guard let lineEnd = head.firstIndex(of: 13) else { return "" }
        let line = head[..<lineEnd].split(separator: 32, omittingEmptySubsequences: true)
        guard line.count >= 2 else { return "" }
        var target = String(decoding: line[1], as: UTF8.self)
        if let q = target.firstIndex(where: { $0 == "?" || $0 == "#" }) { target = String(target[..<q]) }
        return target
    }

    static func isAPI(requestHead head: [UInt8]) -> Bool {
        let p = path(requestHead: head)
        return p == "/api" || p.hasPrefix("/api/")
    }

    static func isUpgrade(requestHead head: [UInt8]) -> Bool {
        headerLines(head).dropFirst().contains { line in
            guard let (name, value) = split(line) else { return false }
            return name == "upgrade" || (name == "connection" && value.lowercased().contains("upgrade"))
        }
    }

    /// Request head lines (bytes mapped 1:1 to scalars, so a rewrite keeps them byte-exact).
    private static func headerLines(_ head: [UInt8]) -> [String] {
        let s = String(String.UnicodeScalarView(head.map { Unicode.Scalar($0) }))
        return s.components(separatedBy: "\r\n").filter { !$0.isEmpty }
    }

    private static func split(_ line: String) -> (String, String)? {
        guard let colon = line.firstIndex(of: ":") else { return nil }
        let name = line[..<colon].trimmingCharacters(in: .whitespaces).lowercased()
        let value = line[line.index(after: colon)...].trimmingCharacters(in: .whitespaces)
        return (name, value)
    }

    /// `head` with its Connection header(s) replaced by `Connection: close` (added if absent).
    static func closingConnection(requestHead head: [UInt8]) -> [UInt8] {
        var lines = headerLines(head)
        guard !lines.isEmpty else { return head }
        var out = [lines.removeFirst()]
        for line in lines where split(line)?.0 != "connection" { out.append(line) }
        out.append("Connection: close")
        let text = out.joined(separator: "\r\n") + "\r\n\r\n"
        return text.unicodeScalars.map { UInt8(truncatingIfNeeded: $0.value) }
    }

    private func rewriteToConnectionClose(headLength: Int) {
        guard let head = buffer.getBytes(at: buffer.readerIndex, length: headLength) else { return }
        let new = Self.closingConnection(requestHead: head)
        var out = ByteBufferAllocator().buffer(capacity: new.count + buffer.readableBytes)
        out.writeBytes(new)
        buffer.moveReaderIndex(forwardBy: headLength)
        out.writeBuffer(&buffer)
        buffer = out
    }
}
