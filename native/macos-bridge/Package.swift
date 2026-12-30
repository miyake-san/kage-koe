// swift-tools-version: 5.9
//
// Ponte nativa macOS particionada por fronteira hexagonal (ADR-0004, RFC 07 §1.2.4):
// - Core (`kage-core-audio`, `kage-core-stt`) linka SOMENTE `KageMacAudio` / `KageMacSpeech`.
// - `KageMacStealth` (AppKit) é exclusivo de `apps/desktop`; `KageMacCalendar` (EventKit) de
//   `kage-mod-calendar`. `just verify-boundaries` falha se AppKit/EventKit vazarem para o Core.
import PackageDescription

let package = Package(
    name: "KageMacBridge",
    platforms: [
        .macOS(.v14)
    ],
    products: [
        .library(name: "KageMacAudio", type: .static, targets: ["KageMacAudio"]),
        .library(name: "KageMacSpeech", type: .static, targets: ["KageMacSpeech"]),
        .library(name: "KageMacStealth", type: .static, targets: ["KageMacStealth"]),
        .library(name: "KageMacCalendar", type: .static, targets: ["KageMacCalendar"]),
    ],
    targets: [
        // Tipos C-ABI compartilhados (somente libc). Sem frameworks Apple.
        .target(name: "KageMacFFI", path: "Sources/KageMacFFI"),
        .target(
            name: "KageMacAudio",
            dependencies: ["KageMacFFI"],
            linkerSettings: [
                .linkedFramework("CoreAudio"),
                .linkedFramework("AudioToolbox"),
                .linkedFramework("AVFoundation"),
            ]
        ),
        .target(
            name: "KageMacSpeech",
            dependencies: ["KageMacFFI"],
            linkerSettings: [.linkedFramework("Speech"), .linkedFramework("AVFoundation")]
        ),
        .target(
            name: "KageMacStealth",
            dependencies: ["KageMacFFI"],
            linkerSettings: [.linkedFramework("AppKit"), .linkedFramework("CoreGraphics")]
        ),
        // Só para os testes: expõe `include/kage_mac_stealth.h` ao Swift, para que eles chamem a
        // ponte pelo header de verdade.
        .target(name: "KageMacStealthHeader", path: "Tests/KageMacStealthHeader"),
        .testTarget(
            name: "KageMacStealthTests",
            dependencies: ["KageMacStealth", "KageMacStealthHeader"]
        ),
        .target(
            name: "KageMacCalendar",
            dependencies: ["KageMacFFI"],
            linkerSettings: [.linkedFramework("EventKit")]
        ),
    ]
)
