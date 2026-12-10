fn main() {
    // iOS builds (on a Mac) link the app's own Swift plugin.
    #[cfg(target_os = "macos")]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("ios") {
        link_ios_plugin();
    }
    tauri_build::build();
}

/// Links `ios/` (WaftPlugin.swift) the way a Tauri plugin links its Swift
/// package: copy Tauri's Swift API next to it, then build and link it with
/// swift-rs. Adapted from tauri-plugin's `build/mobile.rs` (MIT OR Apache-2.0).
#[cfg(target_os = "macos")]
fn link_ios_plugin() {
    use std::path::{Path, PathBuf};

    fn copy_dir(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).expect("create .tauri/tauri-api");
        for entry in std::fs::read_dir(from).expect("read Tauri's iOS API") {
            let entry = entry.expect("read Tauri's iOS API");
            let name = entry.file_name();
            if [".build", "Package.resolved", "Tests"].contains(&name.to_str().unwrap_or("")) {
                continue;
            }
            let target = to.join(&name);
            if entry.file_type().expect("file type").is_dir() {
                copy_dir(&entry.path(), &target);
            } else {
                std::fs::copy(entry.path(), target).expect("copy Tauri's iOS API");
            }
        }
    }

    let ios =
        PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"))
            .join("ios");
    let api = std::env::var("DEP_TAURI_IOS_LIBRARY_PATH")
        .expect("DEP_TAURI_IOS_LIBRARY_PATH: tauri must be a direct dependency");
    let copy = ios.join(".tauri").join("tauri-api");
    let _ = std::fs::remove_dir_all(&copy);
    copy_dir(Path::new(&api), &copy);
    println!("cargo:rerun-if-changed=ios/Sources");
    println!("cargo:rerun-if-changed=ios/Package.swift");
    tauri_utils::build::link_apple_library("waft-ios", &ios);
}
