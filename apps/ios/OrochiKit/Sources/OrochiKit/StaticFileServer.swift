import Foundation
import os
import NIOCore
import NIOHTTP1
import NIOPosix

/// Serves a directory (the bundled web client) over http on 127.0.0.1:<port>, with an SPA
/// fallback to index.html; `/api/*` answers a JSON `not_found`. Demo mode loads the web client
/// from it with the client's built-in mock backend (`localStorage['orochi.mock'] = '1'`).
public final class StaticFileServer: @unchecked Sendable {
    private let root: URL
    private let port: Int
    /// The bound channel; `OSAllocatedUnfairLock` is safe to take from async code (NSLock is not).
    private let channel = OSAllocatedUnfairLock<Channel?>(initialState: nil)

    public init(root: URL, port: Int) {
        self.root = root.standardizedFileURL.resolvingSymlinksInPath()
        self.port = port
    }

    /// Bind and serve; returns `http://127.0.0.1:<port>/`.
    public func start() async throws -> URL {
        await stop()
        let root = self.root
        let bootstrap = ServerBootstrap(group: MultiThreadedEventLoopGroup.singleton)
            .serverChannelOption(ChannelOptions.socketOption(.so_reuseaddr), value: 1)
            .childChannelInitializer { channel in
                channel.pipeline.configureHTTPServerPipeline().flatMapThrowing {
                    try channel.pipeline.syncOperations.addHandler(StaticFileHandler(root: root))
                }
            }
        let ch: Channel
        do {
            ch = try await bootstrap.bind(host: "127.0.0.1", port: port).get()
        } catch {
            throw TunnelError.bindFailed(port: port, detail: "\(error)")
        }
        channel.withLock { $0 = ch }
        let bound = ch.localAddress?.port ?? port
        guard let url = URL(string: "http://127.0.0.1:\(bound)/") else {
            await stop()
            throw TunnelError.bindFailed(port: bound, detail: "bad URL")
        }
        return url
    }

    public func stop() async {
        // No `$0` inside `defer`: older Swift toolchains (the CI runners') reject it.
        let ch: Channel? = channel.withLock { slot in
            let current = slot
            slot = nil
            return current
        }
        try? await ch?.close().get()
    }
}

/// Fixed port for demo mode (outside the 17800-17999 profile range).
public let demoPort = 17790

final class StaticFileHandler: ChannelInboundHandler {
    typealias InboundIn = HTTPServerRequestPart
    typealias OutboundOut = HTTPServerResponsePart

    private let root: URL
    private let alwaysClose: Bool
    private var head: HTTPRequestHead?

    /// `alwaysClose`: answer every request with `Connection: close` and close afterwards (the
    /// tunnel's listener routes per connection, so each request needs a fresh one).
    init(root: URL, alwaysClose: Bool = false) {
        self.root = root
        self.alwaysClose = alwaysClose
    }

    func channelRead(context: ChannelHandlerContext, data: NIOAny) {
        switch unwrapInboundIn(data) {
        case .head(let h): head = h
        case .body: break
        case .end:
            guard let h = head else { return }
            head = nil
            respond(context: context, request: h)
        }
    }

    func errorCaught(context: ChannelHandlerContext, error: Error) { context.close(promise: nil) }

    private func respond(context: ChannelHandlerContext, request: HTTPRequestHead) {
        let isHead = request.method == .HEAD
        guard request.method == .GET || isHead else {
            send(context, request, status: .methodNotAllowed, type: "text/plain; charset=utf-8",
                 body: Data("method not allowed".utf8), isHead: isHead, extra: [("Allow", "GET, HEAD")])
            return
        }
        var path = request.uri
        if let q = path.firstIndex(where: { $0 == "?" || $0 == "#" }) { path = String(path[..<q]) }
        guard let decoded = path.removingPercentEncoding, !decoded.contains("\0"), decoded.hasPrefix("/") else {
            send(context, request, status: .badRequest, type: "text/plain; charset=utf-8",
                 body: Data("bad request".utf8), isHead: isHead)
            return
        }
        let parts = decoded.split(separator: "/", omittingEmptySubsequences: true).map(String.init)
        if parts.contains("..") {
            send(context, request, status: .forbidden, type: "text/plain; charset=utf-8",
                 body: Data("forbidden".utf8), isHead: isHead)
            return
        }
        if parts.first == "api" {
            send(context, request, status: .notFound, type: "application/json",
                 body: Data(#"{"error":{"code":"not_found","message":"demo mode"}}"#.utf8), isHead: isHead)
            return
        }
        let wanted = parts.filter { $0 != "." }
        var file = wanted.reduce(root) { $0.appendingPathComponent($1) }
        var isDir: ObjCBool = false
        if FileManager.default.fileExists(atPath: file.path, isDirectory: &isDir), isDir.boolValue {
            file = file.appendingPathComponent("index.html")
        }
        var resolved = file.resolvingSymlinksInPath()
        if !inRoot(resolved) || !FileManager.default.fileExists(atPath: resolved.path) {
            resolved = root.appendingPathComponent("index.html").resolvingSymlinksInPath()  // SPA fallback
        }
        guard inRoot(resolved), let body = try? Data(contentsOf: resolved) else {
            send(context, request, status: .notFound, type: "text/plain; charset=utf-8",
                 body: Data("not found".utf8), isHead: isHead)
            return
        }
        send(context, request, status: .ok, type: Self.contentType(resolved.pathExtension), body: body, isHead: isHead)
    }

    private func inRoot(_ url: URL) -> Bool {
        url.path == root.path || url.path.hasPrefix(root.path.hasSuffix("/") ? root.path : root.path + "/")
    }

    private func send(
        _ context: ChannelHandlerContext, _ request: HTTPRequestHead, status: HTTPResponseStatus, type: String,
        body: Data, isHead: Bool, extra: [(String, String)] = []
    ) {
        var headers = HTTPHeaders()
        headers.add(name: "Content-Type", value: type)
        headers.add(name: "Content-Length", value: String(body.count))
        headers.add(name: "Cache-Control", value: "no-cache")
        for (k, v) in extra { headers.add(name: k, value: v) }
        let keepAlive = request.isKeepAlive && !alwaysClose
        if !keepAlive { headers.add(name: "Connection", value: "close") }
        context.write(wrapOutboundOut(.head(HTTPResponseHead(version: request.version, status: status, headers: headers))), promise: nil)
        if !isHead {
            var buf = context.channel.allocator.buffer(capacity: body.count)
            buf.writeBytes(body)
            context.write(wrapOutboundOut(.body(.byteBuffer(buf))), promise: nil)
        }
        let loopBound = NIOLoopBound(context, eventLoop: context.eventLoop)
        context.writeAndFlush(wrapOutboundOut(.end(nil))).whenComplete { _ in
            if !keepAlive { loopBound.value.close(promise: nil) }
        }
    }

    static func contentType(_ ext: String) -> String {
        switch ext.lowercased() {
        case "html", "htm": "text/html; charset=utf-8"
        case "js", "mjs": "text/javascript; charset=utf-8"
        case "css": "text/css; charset=utf-8"
        case "svg": "image/svg+xml"
        case "png": "image/png"
        case "json": "application/json"
        case "webmanifest": "application/manifest+json"
        case "woff2": "font/woff2"
        default: "application/octet-stream"
        }
    }
}
