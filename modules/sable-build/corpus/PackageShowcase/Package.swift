// swift-tools-version: 6.0
// PackageShowcase: an original SwiftPM iOS app for the sable build corpus (MIT).
// `sable build` turns the executable target into an iOS Simulator app.
import PackageDescription

let package = Package(
    name: "PackageShowcase",
    platforms: [.iOS(.v17)],
    dependencies: [
        .package(url: "https://github.com/apple/swift-algorithms", from: "1.2.0"),
    ],
    targets: [
        .executableTarget(name: "PackageShowcase", dependencies: ["ShowcaseKit"]),
        .target(
            name: "ShowcaseKit",
            dependencies: [.product(name: "Algorithms", package: "swift-algorithms")],
            resources: [.process("Resources")]
        ),
    ]
)
