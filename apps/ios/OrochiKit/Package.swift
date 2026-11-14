// swift-tools-version:5.10
// OrochiKit: the iOS app's non-UI core (SSH tunnel to a daemon, host profiles, demo file server).
// Builds for macOS too, so `swift test` runs it without a simulator.
import PackageDescription

let package = Package(
    name: "OrochiKit",
    platforms: [.iOS(.v17), .macOS(.v14)],
    products: [.library(name: "OrochiKit", targets: ["OrochiKit"])],
    dependencies: [
        .package(url: "https://github.com/apple/swift-nio.git", from: "2.81.0"),
        .package(url: "https://github.com/apple/swift-nio-ssh.git", from: "0.15.0"),
    ],
    targets: [
        .target(
            name: "OrochiKit",
            dependencies: [
                .product(name: "NIOCore", package: "swift-nio"),
                .product(name: "NIOPosix", package: "swift-nio"),
                .product(name: "NIOHTTP1", package: "swift-nio"),
                .product(name: "NIOSSH", package: "swift-nio-ssh"),
            ]
        ),
        .testTarget(name: "OrochiKitTests", dependencies: ["OrochiKit"]),
    ]
)
