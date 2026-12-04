// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "KageMacBridge",
    platforms: [
        .macOS(.v14)
    ],
    products: [
        .library(
            name: "KageMacBridge",
            type: .static,
            targets: ["KageMacBridge"]
        )
    ],
    targets: [
        .target(
            name: "KageMacBridge",
            path: "Sources/KageMacBridge"
        )
    ]
)
