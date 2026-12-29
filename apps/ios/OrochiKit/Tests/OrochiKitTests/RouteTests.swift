import NIOCore
import XCTest
@testable import OrochiKit

final class RouteTests: XCTestCase {
    var key: DeviceKey!
    var target: HTTPTarget!
    var ssh: SSHFixture!
    var tunnel: SSHTunnel!
    var web: URL!
    var base: URL!

    override func setUp() async throws {
        key = try softwareKey()
        target = try HTTPTarget()
        ssh = try SSHFixture(authorized: key, stdout: "tok-0123456789abcdef\n", forwardDelay: .milliseconds(100))
        let fm = FileManager.default
        web = fm.temporaryDirectory.appendingPathComponent("orochi-route-\(UUID().uuidString)")
        try fm.createDirectory(at: web.appendingPathComponent("assets"), withIntermediateDirectories: true)
        try "<html>bundled</html>".write(to: web.appendingPathComponent("index.html"), atomically: true, encoding: .utf8)
        try "console.log('x')".write(to: web.appendingPathComponent("assets/x.js"), atomically: true, encoding: .utf8)
        let profile = HostProfile(
            name: "test", host: "127.0.0.1", port: ssh.port, user: "tester", daemonPort: target.port,
            tokenCommand: "orochi token", trustedHostKey: ssh.hostKeyOpenSSH)
        tunnel = SSHTunnel(profile: profile, key: key, localPort: 0, webRoot: web)
        base = try await tunnel.start().url
    }

    override func tearDown() async throws {
        await tunnel?.stop()
        ssh?.stop()
        target?.stop()
        try? FileManager.default.removeItem(at: web)
    }

    private func get(_ path: String) async throws -> (String, HTTPURLResponse) {
        let url = URL(string: base.absoluteString + path)!
        let (data, resp) = try await URLSession(configuration: .ephemeral).data(from: url)
        return (String(decoding: data, as: UTF8.self), resp as! HTTPURLResponse)
    }

    func testRootAndRoutesServeBundledIndex() async throws {
        for path in ["/", "/some/route", "/index.html"] {
            let (body, resp) = try await get(path)
            XCTAssertEqual(resp.statusCode, 200, path)
            XCTAssertEqual(body, "<html>bundled</html>", path)
        }
    }

    func testAssetServedFromBundle() async throws {
        let (body, resp) = try await get("/assets/x.js")
        XCTAssertEqual(body, "console.log('x')")
        XCTAssertTrue(resp.value(forHTTPHeaderField: "Content-Type")?.hasPrefix("text/javascript") ?? false)
        XCTAssertTrue(target.connectionHeaders.count <= 1, "only the health check reached the daemon")
    }

    func testAPIReachesDaemonWithConnectionClose() async throws {
        let (body, _) = try await get("/api/tasks?x=1")
        XCTAssertEqual(body, "echo:/api/tasks?x=1")
        let (health, resp) = try await get("/api/health")
        XCTAssertEqual(health, "ok")
        XCTAssertEqual(resp.statusCode, 200)
        let headers = target.connectionHeaders
        XCTAssertGreaterThanOrEqual(headers.count, 2)
        XCTAssertEqual(headers.last ?? nil, "close")
        XCTAssertTrue(headers.allSatisfy { ($0 ?? "").lowercased() == "close" })
    }

    func testPathTraversalStaysInRoot() async throws {
        let (_, resp) = try await get("/%2e%2e/etc/passwd")
        XCTAssertEqual(resp.statusCode, 403)
    }

    func testSniffedHeadAcrossReads() async throws {
        // A head sent in small pieces still routes, and the body after it is replayed intact.
        let port = base.port ?? 0
        let reply = try await rawExchange(port: port, pieces: ["POST /api/x HTTP/1.1\r\nHost: a\r\nCont", "ent-Length: 4\r\n\r\n", "abcd"])
        XCTAssertTrue(reply.contains("echo:/api/x"), reply)
        let web = try await rawExchange(port: port, pieces: ["GET /nope HTTP/1.1\r\nHo", "st: a\r\n\r\n"])
        XCTAssertTrue(web.contains("<html>bundled</html>"), web)
        XCTAssertTrue(web.lowercased().contains("connection: close"), web)
    }

    /// An upload arrives over loopback much faster than the forward opens; it waits, whole.
    func testLargeUploadWhileForwardOpens() async throws {
        let body = Data((0..<(3 << 20)).map { UInt8(truncatingIfNeeded: $0 &* 7 &+ $0 >> 8) })
        let sum = body.reduce(UInt64(0)) { $0 &* 31 &+ UInt64($1) }
        var request = URLRequest(url: URL(string: base.absoluteString + "/api/attachments?name=a.jpg")!)
        request.httpMethod = "POST"
        let (_, resp) = try await URLSession(configuration: .ephemeral).upload(for: request, from: body)
        XCTAssertEqual((resp as? HTTPURLResponse)?.value(forHTTPHeaderField: "X-Body"), "\(body.count):\(sum)")
    }

    func testOversizedHeadIsClosed() async throws {
        let junk = "GET /" + String(repeating: "a", count: 70_000)
        let reply = try await rawExchange(port: base.port ?? 0, pieces: [junk])
        XCTAssertEqual(reply, "")
    }

    func testSilentConnectionIsClosed() async throws {
        await tunnel.stop()
        tunnel.headTimeout = .milliseconds(200)
        base = try await tunnel.start().url
        let began = Date()
        let reply = try await rawExchange(port: base.port ?? 0, pieces: ["GET / HT"])
        XCTAssertEqual(reply, "")
        XCTAssertLessThan(Date().timeIntervalSince(began), 2.5, "closed before the test's own 3s timeout")
    }

    func testConnectionsAreLimited() async throws {
        await tunnel.stop()
        tunnel.maxConnections = 2
        base = try await tunnel.start().url
        let port = base.port ?? 0
        try await Task.sleep(nanoseconds: 300_000_000)  // the health check's connection is gone
        let held = [try connected(port: port), try connected(port: port)]
        try await Task.sleep(nanoseconds: 100_000_000)
        let request = ["GET /nope HTTP/1.1\r\nHost: a\r\n\r\n"]
        let refused = try await rawExchange(port: port, pieces: request)
        XCTAssertEqual(refused, "")
        held.forEach { close($0) }
        try await Task.sleep(nanoseconds: 300_000_000)
        let served = try await rawExchange(port: port, pieces: request)
        XCTAssertTrue(served.contains("<html>bundled</html>"), served)
    }

    // MARK: Parsing

    func testConnectionRewrite() {
        let head = Array("GET /api/x HTTP/1.1\r\nHost: a\r\nConnection: keep-alive\r\nAccept: */*\r\n\r\n".utf8)
        let out = String(decoding: RouteSniffer.closingConnection(requestHead: head), as: UTF8.self)
        XCTAssertEqual(out, "GET /api/x HTTP/1.1\r\nHost: a\r\nAccept: */*\r\nConnection: close\r\n\r\n")
        let bare = Array("GET /api/x HTTP/1.1\r\nHost: a\r\n\r\n".utf8)
        XCTAssertEqual(
            String(decoding: RouteSniffer.closingConnection(requestHead: bare), as: UTF8.self),
            "GET /api/x HTTP/1.1\r\nHost: a\r\nConnection: close\r\n\r\n")
    }

    func testRouteParsing() {
        func head(_ target: String, _ extra: String = "") -> [UInt8] { Array("GET \(target) HTTP/1.1\r\nHost: a\r\n\(extra)\r\n".utf8) }
        XCTAssertTrue(RouteSniffer.isAPI(requestHead: head("/api")))
        XCTAssertTrue(RouteSniffer.isAPI(requestHead: head("/api/events?token=t")))
        XCTAssertFalse(RouteSniffer.isAPI(requestHead: head("/apix")))
        XCTAssertFalse(RouteSniffer.isAPI(requestHead: head("/assets/api/x")))
        XCTAssertFalse(RouteSniffer.isAPI(requestHead: head("/")))
        XCTAssertTrue(RouteSniffer.isUpgrade(requestHead: head("/api/events", "Connection: Upgrade\r\nUpgrade: websocket\r\n")))
        XCTAssertFalse(RouteSniffer.isUpgrade(requestHead: head("/api/x", "Connection: keep-alive\r\n")))
    }

    /// Sends `pieces` with small pauses, half-closes nothing, and returns what comes back until
    /// the server closes (or 3s).
    private func rawExchange(port: Int, pieces: [String]) async throws -> String {
        try await withCheckedThrowingContinuation { cont in
            DispatchQueue.global().async { [self] in
                let fd: Int32
                do { fd = try connected(port: port) } catch { cont.resume(throwing: error); return }
                var tv = timeval(tv_sec: 3, tv_usec: 0)
                setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &tv, socklen_t(MemoryLayout<timeval>.size))
                for p in pieces {
                    _ = p.withCString { send(fd, $0, strlen($0), 0) }
                    usleep(80_000)
                }
                var out = Data()
                var buf = [UInt8](repeating: 0, count: 4096)
                while true {
                    let n = recv(fd, &buf, buf.count, 0)
                    if n <= 0 { break }
                    out.append(contentsOf: buf[..<n])
                }
                close(fd)
                cont.resume(returning: String(decoding: out, as: UTF8.self))
            }
        }
    }

    /// A blocking socket connected to the listener.
    private func connected(port: Int) throws -> Int32 {
        let fd = socket(AF_INET, SOCK_STREAM, 0)
        var addr = sockaddr_in()
        addr.sin_family = sa_family_t(AF_INET)
        addr.sin_port = in_port_t(port).bigEndian
        addr.sin_addr.s_addr = inet_addr("127.0.0.1")
        let rc = withUnsafePointer(to: &addr) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { connect(fd, $0, socklen_t(MemoryLayout<sockaddr_in>.size)) }
        }
        guard rc == 0 else {
            close(fd)
            throw TunnelError.closed
        }
        var one: Int32 = 1
        setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &one, socklen_t(MemoryLayout<Int32>.size))
        return fd
    }
}
