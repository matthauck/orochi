import XCTest
@testable import OrochiKit

final class StaticFileServerTests: XCTestCase {
    var dir: URL!
    var server: StaticFileServer!
    var base: URL!

    override func setUp() async throws {
        let fm = FileManager.default
        dir = fm.temporaryDirectory.appendingPathComponent("orochi-static-\(UUID().uuidString)")
        try fm.createDirectory(at: dir.appendingPathComponent("assets"), withIntermediateDirectories: true)
        try "<html>index</html>".write(to: dir.appendingPathComponent("index.html"), atomically: true, encoding: .utf8)
        try "console.log(1)".write(to: dir.appendingPathComponent("assets/app.js"), atomically: true, encoding: .utf8)
        // A secret next to (outside) the root.
        try "secret".write(to: dir.deletingLastPathComponent().appendingPathComponent("orochi-secret.txt"), atomically: true, encoding: .utf8)
        server = StaticFileServer(root: dir, port: 0)
        base = try await server.start()
    }

    override func tearDown() async throws {
        await server.stop()
        try? FileManager.default.removeItem(at: dir)
        try? FileManager.default.removeItem(at: dir.deletingLastPathComponent().appendingPathComponent("orochi-secret.txt"))
    }

    private func fetch(_ path: String, method: String = "GET") async throws -> (Int, String, HTTPURLResponse) {
        var req = URLRequest(url: URL(string: base.absoluteString.dropLast() + path)!)
        req.httpMethod = method
        let (data, resp) = try await URLSession(configuration: .ephemeral).data(for: req)
        let http = resp as! HTTPURLResponse
        return (http.statusCode, String(decoding: data, as: UTF8.self), http)
    }

    func testServesFile() async throws {
        let (code, body, resp) = try await fetch("/assets/app.js")
        XCTAssertEqual(code, 200)
        XCTAssertEqual(body, "console.log(1)")
        XCTAssertTrue(resp.value(forHTTPHeaderField: "Content-Type")?.hasPrefix("text/javascript") ?? false)
        XCTAssertEqual(resp.value(forHTTPHeaderField: "Cache-Control"), "no-cache")
    }

    func testRootIsIndex() async throws {
        let (code, body, resp) = try await fetch("/")
        XCTAssertEqual(code, 200)
        XCTAssertEqual(body, "<html>index</html>")
        XCTAssertTrue(resp.value(forHTTPHeaderField: "Content-Type")?.hasPrefix("text/html") ?? false)
    }

    func testSPAFallback() async throws {
        let (code, body, _) = try await fetch("/tasks/123?x=1")
        XCTAssertEqual(code, 200)
        XCTAssertEqual(body, "<html>index</html>")
    }

    func testAPIIs404() async throws {
        let (code, body, _) = try await fetch("/api/tasks")
        XCTAssertEqual(code, 404)
        XCTAssertEqual(body, #"{"error":{"code":"not_found","message":"demo mode"}}"#)
    }

    func testHead() async throws {
        let (code, body, resp) = try await fetch("/assets/app.js", method: "HEAD")
        XCTAssertEqual(code, 200)
        XCTAssertEqual(body, "")
        XCTAssertEqual(resp.value(forHTTPHeaderField: "Content-Length"), "14")
    }

    func testTraversalBlocked() async throws {
        for p in ["/../orochi-secret.txt", "/%2e%2e/orochi-secret.txt", "/assets/..%2f..%2forochi-secret.txt"] {
            let (code, body, _) = try await fetch(p)
            XCTAssertNotEqual(body, "secret", p)
            XCTAssertTrue(code == 403 || body == "<html>index</html>", "\(p) -> \(code)")
        }
    }
}
