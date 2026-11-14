import XCTest
@testable import OrochiKit

final class AppLockTests: XCTestCase {
    let t0 = Date(timeIntervalSince1970: 1_800_000_000)

    private func lock(_ away: TimeInterval, _ timeout: AppLockTimeout) -> Bool {
        AppLockPolicy.shouldLock(backgroundedAt: t0, now: t0.addingTimeInterval(away), timeout: timeout)
    }

    func testImmediatelyLocksOnAnyReturn() {
        XCTAssertTrue(lock(0, .immediately))
        XCTAssertTrue(lock(1, .immediately))
    }

    func testThresholdIsInclusive() {
        XCTAssertFalse(lock(59, .oneMinute))
        XCTAssertTrue(lock(60, .oneMinute))
        XCTAssertFalse(lock(299, .fiveMinutes))
        XCTAssertTrue(lock(300, .fiveMinutes))
        XCTAssertFalse(lock(899, .fifteenMinutes))
        XCTAssertTrue(lock(900, .fifteenMinutes))
    }

    func testLongAbsenceAlwaysLocks() {
        for t in AppLockTimeout.allCases { XCTAssertTrue(lock(86_400, t)) }
    }

    func testNeverBackgroundedDoesNotLock() {
        XCTAssertFalse(AppLockPolicy.shouldLock(backgroundedAt: nil, now: t0, timeout: .immediately))
    }

    func testClockMovedBackwardsLocks() {
        XCTAssertTrue(lock(-10, .fifteenMinutes))
    }

    func testThereIsNoOffOption() {
        XCTAssertEqual(AppLockTimeout.allCases.map(\.title),
                       ["Immediately", "After 1 minute", "After 5 minutes", "After 15 minutes"])
    }

    func testStoredValueFallsBackToDefault() {
        XCTAssertEqual(AppLockTimeout.default, .fiveMinutes)
        XCTAssertEqual(AppLockTimeout(stored: nil), .fiveMinutes)
        XCTAssertEqual(AppLockTimeout(stored: "bogus"), .fiveMinutes)
        XCTAssertEqual(AppLockTimeout(stored: "off"), .fiveMinutes)
        XCTAssertEqual(AppLockTimeout(stored: "oneMinute"), .oneMinute)
    }
}
