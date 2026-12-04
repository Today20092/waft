// swift-tools-version:5.3
// The iOS half of the shell (see Sources/WaftPlugin.swift). build.rs links it
// into the app; the layout follows Tauri's plugin template (MIT OR Apache-2.0).

import PackageDescription

let package = Package(
  name: "waft-ios",
  platforms: [
    .iOS(.v13)
  ],
  products: [
    .library(
      name: "waft-ios",
      type: .static,
      targets: ["waft-ios"])
  ],
  dependencies: [
    .package(name: "Tauri", path: ".tauri/tauri-api")
  ],
  targets: [
    .target(
      name: "waft-ios",
      dependencies: [
        .byName(name: "Tauri")
      ],
      path: "Sources")
  ]
)
