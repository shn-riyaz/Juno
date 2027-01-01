// swift-tools-version:5.9
import PackageDescription

let package = Package(
    name: "Juno",
    platforms: [.macOS(.v14)],
    targets: [.executableTarget(name: "Juno", path: "Sources/Juno")]
)
