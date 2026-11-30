// swift-tools-version: 6.1
// Host tools `sable build` runs as processes (docs/build.md). They are built
// for Linux inside the sable-build image; nothing here links Apple code.
import PackageDescription

let package = Package(
    name: "SableBuildTools",
    platforms: [.macOS(.v13)],
    products: [
        .executable(name: "sable-actool", targets: ["sable-actool"]),
    ],
    dependencies: [
        // MIT, clean-room actool: .xcassets -> Assets.car (CoreUI 970).
        .package(url: "https://github.com/xtool-org/AssetKit", revision: "e763558b55fcbb5a443b1d7b2c6f0972d8bd14f7"),
    ],
    targets: [
        .executableTarget(name: "sable-actool", dependencies: [
            .product(name: "AssetKit", package: "AssetKit"),
        ]),
    ]
)
