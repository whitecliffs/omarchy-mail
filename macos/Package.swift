// swift-tools-version: 6.0
import PackageDescription

// The Rust core is built into .build-rust/libomarchy_mail_ffi.a by
// scripts/build-core.sh before `swift build`.
let rustLibrary = Context.packageDirectory + "/.build-rust"

let package = Package(
    name: "OmarchyMail",
    platforms: [.macOS(.v15)],
    products: [
        .executable(name: "OmarchyMail", targets: ["OmarchyMail"]),
    ],
    targets: [
        .systemLibrary(name: "COmarchyMail", path: "Sources/COmarchyMail"),
        .executableTarget(
            name: "OmarchyMail",
            dependencies: ["COmarchyMail"],
            path: "Sources/OmarchyMail",
            linkerSettings: [
                .unsafeFlags(["-L", rustLibrary]),
                .linkedFramework("Security"),
                .linkedFramework("SystemConfiguration"),
                .linkedFramework("CoreFoundation"),
                .linkedFramework("WebKit"),
            ]
        ),
    ]
)
