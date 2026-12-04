# iOS

Read this before building, running or changing the iOS app. App ID `app.usewaft.ios`; the Xcode project is `src-tauri/gen/apple`. Nobody on the team has a Mac or an iPhone yet, so the app is built and run on GitHub's macOS runners: the `iOS` workflow (`.github/workflows/ios.yml`, part of CI) builds for the iOS Simulator, launches the app and uploads screenshots and the app's log as the `ios-simulator` artifact.

## Setup (on a Mac)

Needs Xcode (CI uses the runner's default, 16.4 at the time of writing), Node 22 with pnpm, and the Rust targets (`rustup target add aarch64-apple-ios aarch64-apple-ios-sim`). Run `pnpm install`. Simulator builds need no Apple account or signing.

## Build, run, screenshot in the Simulator

`scripts/ios-sim.sh` does each step; CI runs the same script. With no step it runs `build boot install run "shot launch"`. `WAFT_SIM=<udid>` picks the Simulator (default: the newest iPhone); screenshots and logs go to `WAFT_LOGS` (default `.waft-logs`).

| Step               | Does                                                                                            |
| ------------------ | ----------------------------------------------------------------------------------------------- |
| `build`            | debug build for the Simulator (`pnpm ios build --target aarch64-sim --debug`)                   |
| `boot`             | boots the Simulator and waits until it is ready                                                 |
| `install`          | installs the built `Waft.app`                                                                   |
| `run`              | relaunches the app, its own log into `stdout.log`, and waits `WAFT_SETTLE` seconds (default 15) |
| `shot <name>`      | saves `<name>.png`                                                                              |
| `open <url>`       | opens a URL as a tapped link would (`waft://…`)                                                 |
| `wait_for <regex>` | waits (60 s at most) for a line in the app's own log, `stdout.log`                              |
| `logs`             | the system log for the app (WebKit, UIKit), last 10 minutes, into `ios.log`                     |
| `data`             | prints the app's data folder (`Documents` holds received files)                                 |

Steps run in order and take their argument in the same quotes: `scripts/ios-sim.sh install run "shot home" "open waft://…" "shot link"`.

To see CI's results, open the run's `ios-simulator` artifact, or `gh run download <run id> -n ios-simulator`.

## How the build fits together

- **`pnpm ios <args>`** (`scripts/ios.mjs`) runs `tauri ios <args>` with `staticlib` added to the shell's crate types, then restores `src-tauri/Cargo.toml`. iOS links the shell as a static library; desktop builds leave `staticlib` out because it writes a ~535 MB archive on every build. Always use `pnpm ios`, never `pnpm tauri ios`.
- **Xcode's "Build Rust Code" phase** calls `scripts/ios.mjs xcode-script` with node, so builds started from Xcode link too. It skips pnpm because Xcode strips `CI` from the environment and pnpm then tries to reinstall `node_modules`.
- **Extra system libraries.** iroh's network crates need `SystemConfiguration.framework` and `libresolv` (`OTHER_LDFLAGS = -lresolv`). Rust can't tell Xcode to link them from a static library, so they are in the project.
- **Info.plist.** `tauri ios build` merges `src-tauri/Info.plist` (shared with macOS: the local network prompt and the Bonjour service Nearby announces) and `src-tauri/Info.ios.plist` (iOS only) into `gen/apple/waft_iOS/Info.plist`, and sets the version from `tauri.conf.json`.
- **App icons** in `gen/apple/Assets.xcassets` come from `src-tauri/icons/ios` (the brand thread's folder). Don't run `tauri icon`.

### Regenerating the Xcode project

`pnpm ios init` rewrites `src-tauri/gen/apple`. Afterwards put back what the generator doesn't know, in both `project.yml` and `waft.xcodeproj/project.pbxproj`: the build phase command (`node "${SRCROOT}/../../../scripts/ios.mjs" xcode-script …`), `SystemConfiguration.framework`, `OTHER_LDFLAGS = "$(inherited) -lresolv"`, and the `.gitignore`. Check the diff against the committed project before keeping anything.
