// swift-tools-version:5.10
import PackageDescription
import Foundation

// Keep app sources at the project root while excluding artifacts from this target.
let appExcludedPaths = try FileManager.default.contentsOfDirectory(atPath: Context.packageDirectory)
    .filter { !["main.swift", "DiskSearch.swift", "Package.swift"].contains($0) }

let package = Package(
    name: "Miaosou",
    platforms: [.macOS(.v14)],
    products: [.executable(name: "Miaosou", targets: ["Miaosou"])],
    targets: [
        .target(name: "COilFind", path: "vendor/OilFind/Sources/COilFind", publicHeadersPath: "include"),
        .target(name: "OilFindCore", dependencies: ["COilFind"], path: "dist/Core"),
        .testTarget(name: "LowMemoryTests", dependencies: ["OilFindCore"], path: "macOS/Tests"),
        .executableTarget(
            name: "Miaosou", dependencies: ["OilFindCore"], path: ".",
            exclude: appExcludedPaths, sources: ["main.swift", "DiskSearch.swift"],
            linkerSettings: [
                .linkedFramework("AppKit"), .linkedFramework("Carbon"),
                .linkedFramework("QuickLookUI"), .linkedLibrary("sqlite3")
            ]
        )
    ],
    swiftLanguageVersions: [.v5]
)
