import XCTest
@testable import OrochiKit

final class DeviceKeyTests: XCTestCase {
    func testSoftwareKeyRoundTrip() throws {
        let storage = MemoryStorage()
        let a = try DeviceKeyStore.loadOrCreate(storage: storage, allowSecureEnclave: false)
        XCTAssertFalse(a.isHardwareBacked)
        XCTAssertTrue(a.publicKeyOpenSSH.hasPrefix("ecdsa-sha2-nistp256 "))
        XCTAssertTrue(a.publicKeyOpenSSH.hasSuffix(" orochi-ios"))
        XCTAssertTrue(a.fingerprint.hasPrefix("SHA256:"))
        let b = try DeviceKeyStore.loadOrCreate(storage: storage, allowSecureEnclave: false)
        XCTAssertEqual(a.publicKeyOpenSSH, b.publicKeyOpenSSH)
        let stored = try XCTUnwrap(try storage.load())
        XCTAssertEqual(stored.first, 2)
    }

    func testCorruptBlobThrowsAndIsKept() throws {
        for bad in [Data(), Data([9, 1, 2]), Data([2, 1, 2, 3])] {
            let storage = MemoryStorage(bad)
            XCTAssertThrowsError(try DeviceKeyStore.loadOrCreate(storage: storage, allowSecureEnclave: false))
            XCTAssertEqual(try storage.load(), bad, "a bad key must not be replaced")
        }
    }
}
