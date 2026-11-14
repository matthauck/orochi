import NIOSSH
import XCTest
@testable import OrochiKit

final class TunnelTests: XCTestCase {
    let token = "tok-0123456789abcdef"
    var key: DeviceKey!
    var target: HTTPTarget!
    var ssh: SSHFixture!

    override func setUpWithError() throws {
        key = try softwareKey()
        target = try HTTPTarget()
    }

    override func tearDown() {
        ssh?.stop()
        target?.stop()
    }

    private func makeSSH(stdout: String? = nil, stderr: String = "", exit: Int = 0, authorized: DeviceKey? = nil) throws {
        ssh = try SSHFixture(
            authorized: authorized ?? key, stdout: stdout ?? "Welcome to the box\n\(token)\n", stderr: stderr, exitStatus: exit)
    }

    private func tunnel(trusted: String??, daemonPort: Int? = nil, key k: DeviceKey? = nil) -> SSHTunnel {
        let profile = HostProfile(
            name: "test", host: "127.0.0.1", port: ssh.port, user: "tester", daemonPort: daemonPort ?? target.port,
            tokenCommand: "orochi token", trustedHostKey: trusted ?? ssh.hostKeyOpenSSH)
        return SSHTunnel(profile: profile, key: k ?? key, localPort: 0)
    }

    private func get(_ url: URL, _ path: String) async throws -> String {
        let (data, _) = try await URLSession(configuration: .ephemeral).data(from: url.appendingPathComponent(path))
        return String(decoding: data, as: UTF8.self)
    }

    private func expect(_ expected: TunnelError, _ t: SSHTunnel, file: StaticString = #filePath, line: UInt = #line) async {
        do {
            _ = try await t.start()
            XCTFail("expected \(expected)", file: file, line: line)
        } catch let e as TunnelError {
            XCTAssertEqual(e, expected, file: file, line: line)
        } catch {
            XCTFail("not a TunnelError: \(error)", file: file, line: line)
        }
    }

    func testHappyPath() async throws {
        try makeSSH()
        let t = tunnel(trusted: .some(ssh.hostKeyOpenSSH + " comment-ignored"))
        let steps = Steps()
        let ep = try await t.start { steps.add($0) }
        XCTAssertEqual(ep.token, token)
        XCTAssertEqual(normalizedHostKey(ep.hostKey), normalizedHostKey(ssh.hostKeyOpenSSH))
        XCTAssertTrue(t.isConnected)
        XCTAssertEqual(steps.all.map(\.step), [1, 2, 3, 4])
        XCTAssertEqual(steps.all.first?.text, "Opening the SSH connection")
        let body = try await get(ep.url, "hello")
        XCTAssertEqual(body, "echo:/hello")
        await t.stop()
        XCTAssertFalse(t.isConnected)
    }

    func testUnknownHostKey() async throws {
        try makeSSH()
        await expect(.unknownHostKey(presented: ssh.hostKeyOpenSSH), tunnel(trusted: .some(nil)))
    }

    func testHostKeyChanged() async throws {
        try makeSSH()
        let other = String(openSSHPublicKey: NIOSSHPrivateKey(ed25519Key: .init()).publicKey)
        await expect(.hostKeyChanged(trusted: other, presented: ssh.hostKeyOpenSSH), tunnel(trusted: other))
    }

    func testRejectedKey() async throws {
        try makeSSH(authorized: try softwareKey())
        await expect(.authRejected, tunnel(trusted: nil))
    }

    func testTokenCommandFails() async throws {
        try makeSSH(stdout: "", stderr: "orochi: command not found\n", exit: 1)
        await expect(.tokenFailed(exitStatus: 1, output: "orochi: command not found"), tunnel(trusted: nil))
    }

    func testUnparsableTokenOutput() async throws {
        try makeSSH(stdout: "two words\n")
        await expect(.tokenFailed(exitStatus: 0, output: "two words"), tunnel(trusted: nil))
    }

    func testDaemonNotListening() async throws {
        try makeSSH()
        let t = tunnel(trusted: nil, daemonPort: try freePort())
        do {
            _ = try await t.start()
            XCTFail("expected daemonUnreachable")
        } catch TunnelError.daemonUnreachable {
        } catch {
            XCTFail("wrong error \(error)")
        }
        XCTAssertFalse(t.isConnected)
    }

    func testUnhealthyDaemon() async throws {
        try makeSSH()
        target.stop()
        target = try HTTPTarget(healthStatus: .serviceUnavailable)
        let t = tunnel(trusted: nil)
        do {
            _ = try await t.start()
            XCTFail("expected daemonUnreachable")
        } catch TunnelError.daemonUnreachable(let d) {
            XCTAssertTrue(d.contains("503"), d)
        }
    }

    func testStopThenStartAgain() async throws {
        try makeSSH()
        let t = tunnel(trusted: nil)
        let first = try await t.start()
        await t.stop()
        let second = try await t.start()
        XCTAssertTrue(t.isConnected)
        let body = try await get(second.url, "again")
        XCTAssertEqual(body, "echo:/again")
        _ = first
        await t.stop()
    }

    func testOnDropFiresWhenServerCloses() async throws {
        try makeSSH()
        let t = tunnel(trusted: nil)
        let dropped = expectation(description: "drop")
        let count = Counter()
        t.onDrop = { err in
            XCTAssertEqual(err, .closed)
            count.bump()
            dropped.fulfill()
        }
        _ = try await t.start()
        ssh.dropConnections()
        await fulfillment(of: [dropped], timeout: 5)
        XCTAssertFalse(t.isConnected)
        try await Task.sleep(nanoseconds: 200_000_000)
        XCTAssertEqual(count.value, 1)
    }

    func testOnDropNotFiredByStop() async throws {
        try makeSSH()
        let t = tunnel(trusted: nil)
        let count = Counter()
        t.onDrop = { _ in count.bump() }
        _ = try await t.start()
        await t.stop()
        try await Task.sleep(nanoseconds: 300_000_000)
        XCTAssertEqual(count.value, 0)
    }

    func testBindFailed() async throws {
        try makeSSH()
        // Occupy a port, then ask the tunnel to listen on it.
        let blocker = try HTTPTarget()
        defer { blocker.stop() }
        let profile = HostProfile(
            name: "test", host: "127.0.0.1", port: ssh.port, user: "tester", daemonPort: target.port,
            trustedHostKey: ssh.hostKeyOpenSSH)
        let t = SSHTunnel(profile: profile, key: key, localPort: blocker.port)
        do {
            _ = try await t.start()
            XCTFail("expected bindFailed")
        } catch TunnelError.bindFailed(let port, _) {
            XCTAssertEqual(port, blocker.port)
        }
    }

    func testConnectRefused() async throws {
        let profile = HostProfile(name: "test", host: "127.0.0.1", port: try freePort(), user: "u", trustedHostKey: "ssh-ed25519 AAAA")
        let t = SSHTunnel(profile: profile, key: key, localPort: 0)
        do {
            _ = try await t.start()
            XCTFail("expected connectFailed")
        } catch TunnelError.connectFailed {
        }
    }
}

final class Counter: @unchecked Sendable {
    private let lock = NSLock()
    private var n = 0
    var value: Int { lock.lock(); defer { lock.unlock() }; return n }
    func bump() { lock.lock(); n += 1; lock.unlock() }
}

final class Steps: @unchecked Sendable {
    private let lock = NSLock()
    private var items: [TunnelProgress] = []
    var all: [TunnelProgress] { lock.lock(); defer { lock.unlock() }; return items }
    func add(_ p: TunnelProgress) { lock.lock(); items.append(p); lock.unlock() }
}
