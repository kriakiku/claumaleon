// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "Claumaleon",
    platforms: [.macOS(.v14)],
    dependencies: [
        // Updates from GitHub Releases (see docs/README.md, "Releases and updates").
        .package(url: "https://github.com/sparkle-project/Sparkle", exact: "2.10.1"),
    ],
    targets: [
        .executableTarget(
            name: "Claumaleon",
            dependencies: [.product(name: "Sparkle", package: "Sparkle")],
            path: "Sources/Claumaleon",
            linkerSettings: [
                // bundle.sh puts Sparkle.framework in Contents/Frameworks.
                .unsafeFlags(["-Xlinker", "-rpath", "-Xlinker", "@executable_path/../Frameworks"]),
            ]
        )
    ]
)
