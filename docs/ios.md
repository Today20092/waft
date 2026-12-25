# iOS

Read this before building, running or changing the iOS app. App ID `app.usewaft.ios`; the Xcode project is `src-tauri/gen/apple`. Nobody on the team has a Mac or an iPhone yet, so the app is built and run on GitHub's macOS runners: the `iOS` workflow (`.github/workflows/ios.yml`) builds for the iOS Simulator, launches the app and uploads screenshots and the app's log as the `ios-simulator` artifact. It takes about 36 minutes, so CI runs it on pushes to `main` that change the app, and on a PR only when it changes iOS-only files (`src-tauri/gen/apple`, `src-tauri/ios`, the iOS config, `scripts/ios*`). To run it on a PR branch: `gh workflow run ios.yml --ref <branch>`.

## Setup (on a Mac)

Needs Xcode (CI uses the `macos-26` runner's default, Xcode 26; idb needs 26), Node 22 with pnpm, and the Rust targets (`rustup target add aarch64-apple-ios aarch64-apple-ios-sim`). Run `pnpm install`. Simulator builds need no Apple account or signing.

## Build, run, screenshot in the Simulator

`scripts/ios-sim.sh` does each step; CI runs the same script. With no step it runs `build boot install run "shot launch"`. `WAFT_SIM=<udid>` picks the Simulator (default: the newest iPhone); screenshots and logs go to `WAFT_LOGS` (default `.waft-logs`).

| Step          | Does                                                                                         |
| ------------- | -------------------------------------------------------------------------------------------- |
| `build`       | debug build for the Simulator (`pnpm ios build --target aarch64-sim --debug`)                |
| `boot`        | boots the Simulator and waits until it is ready                                              |
| `install`     | installs the built `Waft.app`                                                                |
| `run`         | relaunches the app and waits `WAFT_SETTLE` seconds (default 15)                              |
| `stop`        | quits the app (to test a link that launches it)                                              |
| `home`        | switches to Settings, so Waft goes to the background                                         |
| `front`       | brings the running app back without relaunching it                                           |
| `shot <name>` | saves `<name>.png`                                                                           |
| `tap <x> <y>` | taps at a point (screenshot pixels ÷ 3), with [idb](https://fbidb.io)                        |
| `open <url>`  | opens a URL as a tapped link would (`waft://…`)                                              |
| `logs`        | the app's own log into `waft.log`, the system log for the app (WebKit, UIKit) into `ios.log` |
| `data`        | prints the app's data folder (`Documents` holds received files)                              |

Steps run in order and take their argument in the same quotes: `scripts/ios-sim.sh install run "shot home" "open waft://…" "shot link"`.

Debug builds open `WAFT_OPEN=<route>` first (`SIMCTL_CHILD_WAFT_OPEN=/me scripts/ios-sim.sh run "shot me"`), for screens a script can't tap its way to.

CI receives a real file. The Simulator shares the Mac's network, so an ignored network test, `ci_serves_a_link_to_the_simulator` in `crates/waft-core/src/tests_network/links.rs`, runs on the Mac as the sender: it shares a 40 MB file as a link and writes the `waft://receive#` link to `$WAFT_CI_LINK`. The job opens that link, taps Receive and switches to Settings, so the Transfer ends in the background. Debug builds move 2 to 6 MB/s here; a bigger file outlasts iOS's background time.

To see CI's results, open the run's `ios-simulator` artifact, or `gh run download <run id> -n ios-simulator`.

## How the build fits together

- **`pnpm ios <args>`** (`scripts/ios.mjs`) runs `tauri ios <args>` with `staticlib` added to the shell's crate types, then restores `src-tauri/Cargo.toml`. iOS links the shell as a static library; desktop builds leave `staticlib` out because it writes a ~535 MB archive on every build. Always use `pnpm ios`, never `pnpm tauri ios`.
- **Xcode's "Build Rust Code" phase** calls `scripts/ios.mjs xcode-script` with node, so builds started from Xcode link too. It skips pnpm because Xcode strips `CI` from the environment and pnpm then tries to reinstall `node_modules`.
- **Extra system libraries.** iroh's network crates need `SystemConfiguration.framework` and `libresolv` (`OTHER_LDFLAGS = -lresolv`). Rust can't tell Xcode to link them from a static library, so they are in the project.
- **Info.plist.** `tauri ios build` merges `src-tauri/Info.plist` (shared with macOS: the local network prompt and the Bonjour service Nearby announces) and `src-tauri/Info.ios.plist` (iOS only) into `gen/apple/waft_iOS/Info.plist`, and sets the version from `tauri.conf.json`.
- **App icons** in `gen/apple/Assets.xcassets` come from `src-tauri/icons/ios` (the brand thread's folder). Don't run `tauri icon`.

### The Swift half

`src-tauri/ios/Sources/WaftPlugin.swift` is the iOS half of the shell, like `WaftPlugin.kt` on Android. `build.rs` links it the way Tauri plugins link their Swift packages (it copies Tauri's Swift API into `src-tauri/ios/.tauri`, git-ignored), and `src-tauri/src/ios.rs` registers it and calls its commands. It reports back through C functions that `ios.rs` exports (`waft_ios_foreground`).

### Regenerating the Xcode project

`pnpm ios init` rewrites `src-tauri/gen/apple`. Afterwards put back what the generator doesn't know, in both `project.yml` and `waft.xcodeproj/project.pbxproj`: the build phase command (`node "${SRCROOT}/../../../scripts/ios.mjs" xcode-script …`), `SystemConfiguration.framework`, `waft_iOS/PrivacyInfo.xcprivacy` as a resource, `OTHER_LDFLAGS = "$(inherited) -lresolv"`, and the `.gitignore`. Check the diff against the committed project before keeping anything.

## Parity with Android

What each Android feature does on iOS, and whether CI's Simulator run proves it (the `ios-simulator` artifact holds the screenshots).

| Feature                                | Android                                        | iOS                                                                                        | Proven in the Simulator                                                                                                                                                                                                                                                                                         |
| -------------------------------------- | ---------------------------------------------- | ------------------------------------------------------------------------------------------ | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Device key                             | Android Keystore                               | iOS keychain (data protection keychain)                                                    | Yes: same device id after a relaunch, no key file in the data folder                                                                                                                                                                                                                                            |
| My device name                         | the name set in Settings                       | `UIDevice.name`: "iPhone" or "iPad" on iOS 16 and later (see next steps)                   | Screenshot of Me: "iPhone 17 Pro" (the Simulator gives the model)                                                                                                                                                                                                                                               |
| Device kind                            | Phone or Tablet by screen width                | Phone, or Tablet on an iPad                                                                | Screenshot of Me (Phone)                                                                                                                                                                                                                                                                                        |
| Pick files                             | document picker, photo picker for media        | dialog plugin: document picker, photo picker for media; copies into Caches                 | Yes: screenshot of the picker                                                                                                                                                                                                                                                                                   |
| Pick a folder to send                  | SAF tree                                       | document picker for a folder, copied into Caches (access lasts only while the URL is held) | Yes: screenshot of the picker                                                                                                                                                                                                                                                                                   |
| Receive target                         | Downloads, or a chosen folder                  | Waft's own folder in Files (On My iPhone › Waft); no folder choice                         | Yes: a real file from the Mac lands there (`received`)                                                                                                                                                                                                                                                          |
| Show a received file                   | opens it                                       | Show in Files (`shareddocuments://`)                                                       | Yes: Files opens at the received file (`show-in-files`)                                                                                                                                                                                                                                                         |
| `waft://` links                        | intent filter                                  | `CFBundleURLTypes`                                                                         | Yes while Waft runs: pair prompt, Receive filled in. A link that launches Waft reaches the page (Tauri 2.13; `waft.log`), but the Simulator doesn't draw the pair sheet it opens: check on the iPhone                                                                                                           |
| `https://usewaft.app/receive` links    | App Links                                      | universal links need the associated domains entitlement                                    | No: paid account (next steps)                                                                                                                                                                                                                                                                                   |
| Share from other apps                  | share target and Direct Share                  | share extension                                                                            | No: not built (next steps)                                                                                                                                                                                                                                                                                      |
| Notifications                          | the setup sheet asks; app settings once denied | the setup sheet shows iOS's prompt; Waft's page in Settings once denied                    | Yes: the sheet, iOS's prompt, then allowed (`setup*`); once denied, "Open settings" opens Settings (`setup-denied`, `setup-settings`; the Simulator shows Settings' main page; Apple documents the app's own page, so check on the iPhone); "Received, 1 item" while Waft is in the background (`background-*`) |
| Staying reachable in the background    | foreground service                             | none: iOS suspends the app soon after it leaves the screen                                 | No: only a real iPhone shows it                                                                                                                                                                                                                                                                                 |
| Finishing a Transfer in the background | foreground service with wake locks             | a background task, about 30 seconds                                                        | Yes: the Transfer keeps going after Waft leaves the screen and ends there (`background-*`, `waft.log`); the 30 s limit only a real iPhone shows                                                                                                                                                                 |
| Theme                                  | system bar colours                             | status bar style                                                                           | Dark mode screenshot (system theme)                                                                                                                                                                                                                                                                             |
| Nearby, LocalSend devices              | mDNS and multicast                             | the same code; real iPhones need Apple's multicast entitlement                             | No: the Simulator uses the Mac's network                                                                                                                                                                                                                                                                        |
| Network changes                        | connectivity callback                          | path monitor (`NWPathMonitor`)                                                             | No: the Simulator has one network                                                                                                                                                                                                                                                                               |
| Updates                                | in-app check for sideloaded builds             | the App Store                                                                              | Not applicable                                                                                                                                                                                                                                                                                                  |
| Open at login, firewall                | not on Android                                 | not on iOS                                                                                 | Not applicable                                                                                                                                                                                                                                                                                                  |

### Android-only code, and what iOS does instead

Every `target_os = "android"` path in `src-tauri` and `crates/waft-core`, checked against iOS:

- `pick_files`, `pick_directory`, `reveal_in_folder`, `permissions`, `ask_permission`: iOS has its own branch (dialog plugin, `WaftPlugin.swift`).
- `download_dir`: iOS uses the app's Documents, shown in Files.
- `read_item`, `receive_sink` (content URIs, SAF trees): Android-only storage; iOS reads and writes plain paths.
- `vpn_takes_lan`: Android reports a VPN that takes the local network; iOS gives apps no such signal, so the core's default (no) applies.
- `set_share_targets` (Direct Share contacts): belongs to the share extension (next steps).
- `network_changed` callback: iOS calls it from `NWPathMonitor`.
- Keep-alive and the LocalSend device type: iOS shares Android's phone values.
- `installer` (whether a store updates this install, for the update check): none on iOS; the App Store updates the app.
- `descriptor_path` (`/proc/self/fd`): Linux and Android only; iOS copies picked files instead.

iOS has no `TODO(waft)` of its own. Three shell commands return `CoreError::Unimplemented` on iOS, as they do on Android, because they are desktop features: opening at login (`autostart.rs`), the firewall (`firewall.rs`) and in-app updates (`updater.rs`). The UI hides them on phones. The core's remaining `TODO(waft)`s cover the browser build and Wormhole receives, the same on every platform.

## Next steps (need an Apple developer account)

Nothing below is half-built; each needs the 99 USD a year membership, a real iPhone, or both.

1. **Signing.** Set `bundle.iOS.developmentTeam` in `src-tauri/tauri.ios.conf.json` (or `APPLE_DEVELOPMENT_TEAM`), then `pnpm ios build` for a device and `pnpm ios dev` with the phone attached. Register `app.usewaft.ios` in the developer portal.
2. **Multicast entitlement** (`com.apple.developer.networking.multicast`). Nearby (mDNS on `_waft._udp` and `_peerdrop._udp`) and LocalSend discovery send their own multicast packets, which iOS blocks on a real device without it. Apply as soon as the account exists: approval takes time. Contacts, links and the relay work without it.
3. **Universal links.** Add `applinks:usewaft.app` to `waft_iOS.entitlements` and serve `apple-app-site-association` from `site/public/.well-known/` with the team id, so `https://usewaft.app/receive` and `/pair` links open the app, as App Links do on Android.
4. **Device name.** Ask Apple for `com.apple.developer.device-information.user-assigned-device-name`, so My device shows the name the person gave their iPhone instead of "iPhone".
5. **Push notifications** to wake a suspended iPhone when a Contact sends: the relay design in `docs/research/p2p-notifications.md` (a Worker that sends to APNs, a push token swapped at Pairing, a notification service extension that decrypts).
6. **Share extension**, the iOS version of Android's share target: a second target in the Xcode project and an App Group to hand files to the app.
7. **On the iPhone:** test Nearby on real Wi-Fi, background suspension during a Transfer, a Waft QR code scanned with the Camera app while Waft is closed (the `waft://` link must open the pair sheet; the Simulator never draws it), and the photo picker with real photos.
8. **Offline sends between iPhones** over Apple peer-to-peer Wi-Fi: an iroh custom transport on Network.framework, with iroh pinned to 1.6.0 (ADR 0018, issue #253). The core side is proven with an in-memory transport; the iOS adapter needs two real iPhones.
9. **App Store:** TestFlight, the App Privacy answers (they must match `PrivacyInfo.xcprivacy`), screenshots and the listing.
