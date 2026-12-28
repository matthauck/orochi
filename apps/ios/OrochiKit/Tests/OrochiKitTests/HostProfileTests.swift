import XCTest
@testable import OrochiKit

final class HostProfileTests: XCTestCase {
    func testLocalPortMatchesCLIRule() {
        XCTAssertEqual(fnv1a32(""), 0x811c_9dc5)
        XCTAssertEqual(fnv1a32("a"), 0xe40c_292c)  // FNV-1a test vector
        let p = HostProfile.localPort(for: "devbox")
        XCTAssertTrue((17800..<18000).contains(p))
        XCTAssertEqual(p, HostProfile.localPort(for: "devbox"))
        XCTAssertNotEqual(HostProfile.localPort(for: "a"), HostProfile.localPort(for: "b"))
    }

    func testParseToken() {
        XCTAssertEqual(parseToken("motd line\n\nabc123\n"), "abc123")
        XCTAssertNil(parseToken("two words"))
        XCTAssertNil(parseToken("\n \n"))
    }

    func testProblems() {
        let a = HostProfile(name: "devbox", host: "devbox", user: "me")
        XCTAssertEqual(a.problems(among: [a]), [])
        var b = a
        b.id = UUID()
        XCTAssertFalse(b.problems(among: [a]).isEmpty)
        XCTAssertFalse(HostProfile(name: "Bad Name", host: "h", user: "u").problems(among: []).isEmpty)
    }

    func testFingerprint() {
        // Blob "hello" base64 = aGVsbG8=; SHA256("hello") base64 without padding.
        XCTAssertEqual(HostKeyFingerprint.sha256(openSSH: "ssh-ed25519 aGVsbG8= c"),
                       "SHA256:LPJNul+wow4m6DsqxbninhsWHlwfp0JecwQzYpOLmCQ")
    }

    func testDefaultTokenCommand() {
        XCTAssertTrue(HostProfile.defaultTokenCommand.hasSuffix("orochi session new --client ios --scope mobile'"))
        XCTAssertEqual(HostProfile(name: "a", host: "h", user: "u").effectiveTokenCommand, HostProfile.defaultTokenCommand)
    }

    func testRestrictedLine() {
        XCTAssertEqual(restrictedAuthorizedKeysLine(publicKey: "ecdsa-sha2-nistp256 AAAA x"),
                       #"restrict,port-forwarding,permitopen="127.0.0.1:7878",permitlisten="localhost:1",command="~/.local/bin/orochi session new --client ios --scope mobile" ecdsa-sha2-nistp256 AAAA x"#)
    }

    /// `port-forwarding` re-enables remote forwards too, so the line must limit both directions.
    /// (`permitlisten="none"` is not an option: sshd rejects a line that has it.)
    func testRestrictedLineLimitsBothForwardDirections() {
        let options = restrictedAuthorizedKeysLine(publicKey: "k", daemonPort: 9000).split(separator: ",").map(String.init)
        XCTAssertTrue(options.contains(#"permitopen="127.0.0.1:9000""#))
        XCTAssertTrue(options.contains(#"permitlisten="localhost:1""#))
    }
}
