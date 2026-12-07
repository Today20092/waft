# How Waft updates itself, and how to make it unattended

Question: how does Waft update on desktop, Android, iOS and the web today? Can updates run unattended in the background, and does Waft already do that correctly and efficiently?

Researched 2026-12-06 against Waft `main` at `7c21827`, `tauri-plugin-updater` 2.14.1 (from `Cargo.lock`, source read from the local Cargo registry), the live `latest.json` for v0.9.0 and the live usewaft.app headers. External claims come from the Tauri docs, Android developer docs and Play policy, Apple support and Cloudflare docs. Nothing was installed or updated on a real device; **unverified** marks claims that need a device check.

**Short answer:** Desktop already updates unattended, and the design is sound: it checks a small signed static feed at launch and every 6 hours, downloads and verifies in the background, and installs only after Waft has been idle for 5 minutes with its window out of the way and no transfer, offer, Outbox delivery or held send running. It relaunches the way it was (tray or on screen). Installs that can't update without an administrator (`.deb`, Program Files) fall back to "Restart to update". Android leaves Play installs to Play and only nudges sideloaded installs to download the APK by hand. iOS isn't shipped; the App Store will handle it. The web app is always the deployed version. The gaps are at the edges: a window left open on screen blocks the update forever and silently, the downloaded installer sits in RAM (90 MB for the AppImage), MSI installs are offered the NSIS installer, macOS can pop an admin password prompt during an "unattended" install, and an Android update stops background presence until the app is opened again. Fix the first two before anything else.

## 1. Current state per platform

### One feed for everything

- Every platform reads `https://github.com/Today20092/waft/releases/latest/download/latest.json` (`src-tauri/tauri.conf.json:55-57`, `src-tauri/gen/android/app/src/main/java/app/usewaft/android/WaftPlugin.kt:105`, `docs/releasing.md:44`).
- GitHub's `/releases/latest/` skips drafts and pre-releases, so only stable releases are offered, and while only pre-releases exist the feed is a 404 that the app ignores (`docs/releasing.md:44`, `src-tauri/src/updater.rs:322-326`).
- The release workflow writes `latest.json` from the `.sig` files with `node scripts/release.mjs feed` (`.github/workflows/release.yml:208-211`, `scripts/release.mjs:79-109`). The keys are `windows-x86_64` (NSIS `-setup.exe`), `linux-x86_64` and `linux-x86_64-appimage` (AppImage), `linux-x86_64-deb` (`.deb`), and `darwin-aarch64` plus `darwin-x86_64` (one universal `.app.tar.gz`) (`scripts/release.mjs:81-87`). The live v0.9.0 feed has exactly those six keys.
- Bundles are signed with Waft's own minisign key; the public key is in `src-tauri/tauri.conf.json:54`, the private key is a repo secret, and `createUpdaterArtifacts` is turned on only in release builds with the secret (`.github/workflows/release.yml:87-95`, `.github/workflows/package.yml:49-52`, `:91-94`, `docs/releasing.md:46-48`).
- v0.9.0 update payload sizes (from `gh release view`): Windows NSIS 8.5 MB, macOS `.app.tar.gz` 20.2 MB, `.deb` 11.7 MB, AppImage 89.5 MB, Android APK 27.1 MB.

### Desktop (Windows, macOS, Linux)

| Aspect               | What Waft does                                                                                                                                                                                                                                                                                           | Where                                                                                                              |
| -------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------ |
| Library              | `tauri-plugin-updater` 2.14.1, desktop only                                                                                                                                                                                                                                                              | `src-tauri/Cargo.toml:60`, `src-tauri/src/lib.rs:664-667`                                                          |
| Who checks           | The Rust shell, in one background task; the UI only reads its state                                                                                                                                                                                                                                      | `src-tauri/src/updater.rs:446-480`, `:80-87`, `src/core/react.tsx:149-177`                                         |
| When                 | At launch, then every 6 hours, including while hidden in the tray; "Try again" checks at once                                                                                                                                                                                                            | `updater.rs:160`, `:448-454`, `:474-477`                                                                           |
| Download             | Automatic, in the background, right after a check finds a newer version; skipped when that version is already downloaded; the plugin verifies the signature                                                                                                                                              | `updater.rs:328-343`                                                                                               |
| Install              | Automatic when the setting **Install updates automatically** is on (default on), the install isn't manual-only, the update is `Ready`, and Waft has been idle for 5 minutes. Idle means the window is hidden or minimized and `Core::busy()` is false; `busy()` is checked again right before installing | `updater.rs:162-164`, `:438-441`, `:455-473`, `crates/waft-core/src/settings.rs:95-97`, `:128`                     |
| What blocks it       | A running transfer, a pending offer, pair request or conflict, an Outbox entry that is delivering, or held-send work                                                                                                                                                                                     | `crates/waft-core/src/lib.rs:277-292`; tested for an open offer in `crates/waft-core/src/tests_network.rs:779-780` |
| Relaunch             | Restarts after install; comes back in the tray if the window was closed, on screen if it was minimized; shows "Updated to Waft X" once                                                                                                                                                                   | `updater.rs:356-388`, `:466-471`, `src-tauri/src/lib.rs:682-692`, `src/components/sections/UpdateNotice.tsx:71-90` |
| Failure              | A failed download sets `Failed` and waits for the next 6-hour check. Each install attempt is recorded in `update-attempt.json`; after 2 failed installs of one version it waits for "Try again". Offline or a 404 feed is silent                                                                         | `updater.rs:165-168`, `:197-237`, `:322-326`, `:336-341`, `:344-351`, `:390-407`                                   |
| Manual-only installs | `.deb`/`.rpm` on Linux and any Windows install under Program Files: the setting is off and disabled, and a toast offers "Restart to update"                                                                                                                                                              | `updater.rs:280-306`, `src/routes/settings.tsx:285-310`, `UpdateNotice.tsx:34-69`                                  |
| Notice               | No toast when the update installs by itself; a 10-second toast with "Restart to update" when someone has to act                                                                                                                                                                                          | `UpdateNotice.tsx:42-69`                                                                                           |

Per format:

- **Windows NSIS** (website, winget, Chocolatey all ship the `-setup.exe`: `site/src/data/releases.ts:12`, `.github/workflows/distribute.yml:37`, `packaging/chocolatey/tools/chocolateyinstall.ps1:6`). `installMode: "quiet"` (`tauri.conf.json:58-60`); NSIS defaults to a per-user install, so no UAC prompt. The plugin runs the installer with `/S /UPDATE /R` and then calls `std::process::exit(0)`; `/R` makes the installer relaunch Waft with the same arguments (`tauri-plugin-updater-2.14.1/src/updater.rs:1009-1050`, `:1058-1078`, `src/config.rs:41-58`).
- **Windows MSI**: built for stable releases only (`.github/workflows/release.yml:91-93`) and linked only from the GitHub release page. The feed has no `windows-x86_64-msi` key, so an MSI install gets the NSIS installer (see gap 3).
- **macOS** `.dmg` / Homebrew: the updater swaps the `.app` bundle from the `.app.tar.gz`. The Homebrew cask sets `auto_updates` so `brew upgrade` leaves it alone (`docs/releasing.md:36`). The app is ad-hoc signed and not notarized (`docs/releasing.md:25`); the device key was moved out of the keychain because every ad-hoc-signed update asked for the login password (`src-tauri/src/platform.rs:374-377`), so that problem is already solved.
- **Linux AppImage**: replaced in place, unattended. **`.deb`**: installed with `pkexec dpkg -i` on request only (`tauri-plugin-updater-2.14.1/src/updater.rs:1336`, `:1382-1390`), so manual-only. The feed's `-deb` key stops a `.deb` install from downloading the AppImage (`scripts/release.mjs:82-85`).

### Android

- **Channels:** a GitHub APK (arm64 only, 27 MB) on every release, and an AAB uploaded to Google Play's internal track as a draft (`.github/workflows/release.yml:145-148`, `:227-252`). Play is in closed testing with production not yet unlocked (`docs/play/README.md:10-14`). Obtainium is mentioned as a way to follow GitHub releases (`docs/releasing.md:40`).
- **Play installs:** the app never checks; `latestVersion` returns nothing when the installer is `com.android.vending` (`WaftPlugin.kt:428-440`).
- **Sideloaded installs:** the UI calls `check_for_update` once per app process (`src/core/react.tsx:164-170`); Kotlin reads the feed with 10-second timeouts (`WaftPlugin.kt:441-453`); Rust compares versions with semver (`src-tauri/src/updater.rs:88-100`, `:108-120`). If newer, a toast with "Download" opens the GitHub release page in the browser (`UpdateNotice.tsx:19-22`). Download and install are fully manual.
- **After any update** the process is replaced. The manifest has no `MY_PACKAGE_REPLACED` or `BOOT_COMPLETED` receiver (`rg` over `src-tauri/gen/android/app/src/main/AndroidManifest.xml`), so the presence foreground service (`AndroidManifest.xml:76`) doesn't come back until the app is opened, unless push wake brings it up (ADR 0016).

### iOS

Not shipped; CI builds for the Simulator only. `check_for_update` returns `None` and `install_update` returns `Unimplemented` (`src-tauri/src/updater.rs:101-105`, `:132-138`, `docs/ios.md:74`, `:88`, `:91`). App Store and TestFlight are still to do (`docs/ios.md:104`).

### Web (usewaft.app/receive and /pair)

- No service worker (`rg` for `serviceWorker`, `workbox`, `vite-plugin-pwa` finds nothing) and no `_headers` file (`site/public/` has none; `site/wrangler.jsonc:6-9`).
- Live responses for the HTML, the hashed `/assets/index-*.js` and the unhashed `/wasm/waft_web_bg.wasm` all carry `Cache-Control: public, max-age=0, must-revalidate` with an ETag, Cloudflare's default for static assets. Every load revalidates, so a reload always gets the deployed version; an open tab keeps the old one until it reloads. `checkForUpdate` is a no-op in the browser (`src/core/wasm-adapter.ts:76`).

## 2. What "unattended background update" can mean per platform

### Desktop: Tauri updater

- The API separates `check()`, `download()` and `install()`; `downloadAndInstall` is only a shortcut. Waft uses the separate calls, which is the pattern needed for "download now, install later" (https://v2.tauri.app/plugin/updater/).
- Feed: a static JSON (as Waft uses) or a dynamic server that answers `204 No Content` when there's nothing new; keys are `OS-ARCH` (https://v2.tauri.app/plugin/updater/). The plugin first looks for `{os}-{arch}-{bundle_type}`, then `{os}-{arch}` (`tauri-plugin-updater-2.14.1/src/updater.rs:46-47`, `:260`).
- Windows `installMode`: `passive` (small progress window, no interaction, the default), `basicUi` (needs interaction), `quiet` (no feedback, can't ask for admin, so only for per-user installs). "On Windows the application is automatically exited when the install step is executed due to a limitation of Windows installers"; `on_before_exit` runs code first (https://v2.tauri.app/plugin/updater/). So on Windows, installing always means quitting, which is why an idle gate is needed.
- `createUpdaterArtifacts: true` makes the AppImage itself the Linux updater bundle and `.app.tar.gz` the macOS one (https://v2.tauri.app/plugin/updater/). Only the AppImage replaces itself without root; `.deb` needs `pkexec` (plugin source above).
- macOS: if the app bundle's folder isn't writable, the plugin runs the swap through AppleScript `with administrator privileges`, which shows a password dialog (`tauri-plugin-updater-2.14.1/src/updater.rs:1561-1591`).
- `download()` collects the whole file into a `Vec<u8>` in memory; there is no resume (`tauri-plugin-updater-2.14.1/src/updater.rs:819-887`).
- No delta updates: each update downloads the full bundle. Not supported by the plugin as far as its docs and source show.

The best unattended pattern on desktop is what Waft does (check, download early, install at a safe idle moment), plus installing when the user quits, which costs nothing because the app is closing anyway.

### Android

- **Google Play:** apps update automatically by default, over Wi-Fi only or any network depending on the user's Play setting (https://support.google.com/googleplay/answer/113412). Play decides when; the app can't force it. Play's exact conditions (charging, idle, app not in the foreground) aren't documented on that page: **unverified**.
- **Play In-App Updates API:** "flexible" downloads in the background while the app runs and installs when the app asks; "immediate" is a full-screen flow that blocks the app until updated. It works only for installs from Play (https://developer.android.com/guide/playcore/in-app-updates). For Waft, a flexible update that calls `completeUpdate()` when `Core::busy()` is false would be the Play equivalent of the desktop idle install. With Play's own auto-update already on by default, it adds little.
- **Play policy:** "An app distributed via Google Play may not modify, replace, or update itself using any method other than Google Play's update mechanism" (https://support.google.com/googleplay/android-developer/answer/9888379). So any self-update code must be left out of the Play build.
- **Sideloaded self-update:** with `REQUEST_INSTALL_PACKAGES`, `PackageInstaller.SessionParams.setRequireUserAction(USER_ACTION_NOT_REQUIRED)` installs without a prompt when the app targets a recent enough API (34+ on Android 15, 35+ on the next) and the installer is the update owner, the installer of record, or "updating itself" (https://developer.android.com/reference/android/content/pm/PackageInstaller.SessionParams#setRequireUserAction(int)). Waft targets API 37 (`src-tauri/gen/android/app/build.gradle.kts:38`), so a GitHub-only build could update itself silently after the user grants "install unknown apps" once. Whether Android 14+ update ownership, claimed by another installer, blocks a self-update in practice is **unverified**.
- **Coming back after an update:** apps may start a foreground service from an `ACTION_MY_PACKAGE_REPLACED` receiver (an exemption from background-start limits) (https://developer.android.com/develop/background-work/services/fgs/restrictions-bg-start). Android 15 limits which FGS types a `BOOT_COMPLETED` receiver may start (same page); whether `connectedDevice` is allowed from `MY_PACKAGE_REPLACED` on Android 15+ is **unverified**.

### iOS

App Store apps update automatically by default, and users can turn that off (https://support.apple.com/en-us/HT202180). TestFlight builds expire after 90 days (https://developer.apple.com/help/app-store-connect/test-a-beta-version/testflight-overview/). There is nothing for Waft to build; an app can only send people to its App Store page.

### Web

Without a service worker the browser fetches the deployed version on each load, which is the simplest correct behaviour for a page people open briefly. Cloudflare's default is `public, max-age=0, must-revalidate`, and a `_headers` file can override it per path (https://developers.cloudflare.com/workers/static-assets/headers/).

## 3. Is Waft doing it correctly and efficiently?

Mostly yes. What it gets right:

- **Doesn't break transfers.** The install waits for `Core::busy()` to be false for 5 minutes and checks it again just before installing (`updater.rs:455-465`), and Outbox entries that are only waiting are saved to disk and survive the restart (`crates/waft-core/src/outbox.rs:130`).
- **Doesn't grab the screen.** It never installs while the window is visible, and it relaunches the way it was (`updater.rs:435-441`, `:466-471`).
- **Cheap to check.** A 3.5 KB static JSON from GitHub's CDN at launch and every 6 hours; one download per version, reused across checks (`updater.rs:329-332`).
- **Signed and safe.** The signature is checked before install, a failing version is capped at 2 tries, and offline is silent.
- **Honest about what it can't do.** `.deb`, `.rpm` and Program Files installs are detected and switch to manual (`updater.rs:280-306`). Windows uses `quiet` only because the NSIS install is per-user.
- **No rc users stuck on a broken rc** being forced forward: rc installs move to the next stable release (`updater.rs:492-497`). The price is that rc testers never get the next rc by themselves.

Not a problem, checked: Windows `process::exit(0)` skips `RunEvent::Exit`, but `crash::clean_exit` only removes a panic note, so no false crash report follows (`src-tauri/src/lib.rs:826-829`, `src-tauri/src/crash.rs:110-116`).

## 4. Gaps and ranked recommendations

1. **A window left on screen blocks the update forever, and nobody is told.** `away()` needs the window hidden or minimized (`updater.rs:438-441`), and with the setting on, the toast is skipped (`UpdateNotice.tsx:52`). Someone who keeps Waft open behind other windows stays on the old version, with "Ready" visible only in Settings. Fix: (a) install on quit: when the tray's Quit (`src-tauri/src/tray.rs:28`) or `RunEvent::ExitRequested` (`src-tauri/src/lib.rs:826`) fires with an update `Ready` and `busy()` false, install with `restart_after_install(false)`; (b) if an update has been `Ready` for more than a day or two, show the "Restart to update" toast even in automatic mode. Files: `src-tauri/src/updater.rs`, `src-tauri/src/tray.rs`, `src-tauri/src/lib.rs`, `src/components/sections/UpdateNotice.tsx`.
2. **The downloaded update stays in RAM until it installs.** `ready` holds `Arc<Vec<u8>>` (`updater.rs:188-189`, `:335`), which is 89.5 MB for the AppImage, 20 MB on macOS and 8.5 MB on Windows, possibly for days while the window stays open, and it is lost on restart, so a user who quits re-downloads it. Fix: write the bytes to the app cache folder (named by version), drop them from memory, read them back in `install()`, and reuse the file after a restart. File: `src-tauri/src/updater.rs`.
3. **MSI installs get the NSIS installer.** The feed has no `windows-x86_64-msi` key (`scripts/release.mjs:81`), so "Restart to update" on an MSI (Program Files) install runs the per-user NSIS installer. Whether that leaves two copies or migrates the MSI one is **unverified**. Fix: either add `[/\.msi$/, ['windows-x86_64-msi']]` to the feed map and upload the `.msi.sig` in `release.yml` (`:91-101`), or stop building the MSI, since no channel links it.
4. **macOS can ask for an admin password during an "unattended" install.** If the bundle's folder isn't writable (a standard user, an app placed in `/Applications` by an admin), the plugin shows an administrator prompt (`tauri-plugin-updater-2.14.1/src/updater.rs:1579-1591`), and `manual_only()` has no macOS branch (`updater.rs:280-306`). Fix: on macOS, return manual-only when the parent of the `.app` isn't writable by this user. Do the same for an AppImage in a read-only folder. File: `src-tauri/src/updater.rs`.
5. **Android updates stop background presence until the app opens.** No `MY_PACKAGE_REPLACED` receiver (gap in `AndroidManifest.xml`). Without push wake, a Contact can't reach the phone after Play or the APK updates it. Fix: add a receiver that starts the presence service when `wants_presence` was true, and check that `connectedDevice` may start from it on Android 15+ (**unverified**). Files: `src-tauri/gen/android/app/src/main/AndroidManifest.xml`, a new Kotlin receiver beside `WaftPlugin.kt`.
6. **A login launch's `--hidden` carries into the relaunch.** `started_hidden()` reads the process arguments (`src-tauri/src/autostart.rs:23-25`), and both NSIS `/ARGS` and `app.restart()` reuse them (`tauri-plugin-updater-2.14.1/src/lib.rs:96`, `src/updater.rs:1063-1078`). A Waft started at login, then opened and minimized, comes back hidden after an update, not "on screen" as `docs/releasing.md:31` says. Fix: in `setup`, let a relaunch from an update override `started_hidden()` (`relaunched_hidden` already knows), or drop `--hidden` from the restart arguments. Files: `src-tauri/src/lib.rs:686-691`, `src-tauri/src/updater.rs`. Low impact.
7. **Sideloaded Android: keep it manual for now.** A silent self-update is possible (section 2) but needs `REQUEST_INSTALL_PACKAGES`, which must stay out of the Play build, so it means a second Android flavor. Not worth it before Play production. Cheaper: skip the "Download" toast when the installer is Obtainium, which already updates the app (`WaftPlugin.kt:430-440`), and check again when the app comes back to the foreground after a long time, not only once per process (`src/core/react.tsx:164-170`).
8. **Play and GitHub APKs may not update each other.** If Play App Signing re-signs with its own key (`docs/android.md:74` hints it may), a GitHub APK user can't move to Play without uninstalling, which loses the device key. **Unverified**; check the app-signing key in Play Console and say which channel to pick in the download section.
9. **rc testers aren't updated to the next rc.** By design (`docs/releasing.md:44`). If testers need it, add an opt-in "pre-release" feed (a second `latest.json` uploaded to a fixed release or served by `services/api`) selected with `updater_builder().endpoints(...)`. Files: `src-tauri/src/updater.rs`, `scripts/release.mjs`, `crates/waft-core/src/settings.rs`. Low.
10. **Debug builds run the updater too** (no `debug_assertions` guard in `updater.rs:446`). A `pnpm tauri dev` instance left minimized could install the released app over itself when a newer stable exists. Skip the automatic install in debug builds. Low.
11. **Windows quits without shutting the core down.** `process::exit(0)` skips `RunEvent::Exit`; use `on_before_exit` to close the iroh endpoint so peers see a clean disconnect. Low.
12. **Web: cache hashed assets for good.** A `site/public/_headers` rule `/assets/*` → `Cache-Control: public, max-age=31536000, immutable` saves a revalidation per file per visit. Keep the HTML and the unhashed `/wasm/*` at the default revalidate. Low.

Things not worth doing: delta updates (the plugin has none, and 8.5 MB on Windows is small), checking more often than 6 hours (releases are days apart), `passive` mode on Windows (it would show a progress window on an unattended install).

## 5. Sources

Repo (at `7c21827`): `src-tauri/src/updater.rs`, `src-tauri/tauri.conf.json`, `src-tauri/src/lib.rs`, `src-tauri/src/autostart.rs`, `src-tauri/src/crash.rs`, `src-tauri/src/platform.rs`, `src-tauri/src/tray.rs`, `src-tauri/Cargo.toml`, `crates/waft-core/src/lib.rs`, `crates/waft-core/src/settings.rs`, `crates/waft-core/src/outbox.rs`, `src/core/react.tsx`, `src/core/wasm-adapter.ts`, `src/components/sections/UpdateNotice.tsx`, `src/routes/settings.tsx`, `src-tauri/gen/android/app/src/main/java/app/usewaft/android/WaftPlugin.kt`, `src-tauri/gen/android/app/build.gradle.kts`, `src-tauri/gen/android/app/src/main/AndroidManifest.xml`, `scripts/release.mjs`, `.github/workflows/release.yml`, `.github/workflows/package.yml`, `.github/workflows/distribute.yml`, `packaging/chocolatey/tools/chocolateyinstall.ps1`, `site/src/data/releases.ts`, `site/wrangler.jsonc`, `docs/releasing.md`, `docs/android.md`, `docs/ios.md`, `docs/play/README.md`.

Plugin source: `tauri-plugin-updater` 2.14.1, `src/updater.rs` and `src/config.rs`, from crates.io (upstream: https://github.com/tauri-apps/plugins-workspace/tree/v2/plugins/updater). Line numbers are for that version.

External:

- Tauri updater plugin: https://v2.tauri.app/plugin/updater/
- Android `PackageInstaller.SessionParams.setRequireUserAction`: https://developer.android.com/reference/android/content/pm/PackageInstaller.SessionParams#setRequireUserAction(int)
- Play In-App Updates: https://developer.android.com/guide/playcore/in-app-updates
- Foreground service background-start exemptions: https://developer.android.com/develop/background-work/services/fgs/restrictions-bg-start
- Play Device and Network Abuse policy (no self-updates): https://support.google.com/googleplay/android-developer/answer/9888379
- Play automatic updates for users: https://support.google.com/googleplay/answer/113412
- Apple, updating apps automatically: https://support.apple.com/en-us/HT202180
- TestFlight overview (90-day builds): https://developer.apple.com/help/app-store-connect/test-a-beta-version/testflight-overview/
- Cloudflare Workers static asset headers: https://developers.cloudflare.com/workers/static-assets/headers/

Live checks on 2026-12-06: `latest.json` for v0.9.0 (six platform keys), `gh release view v0.9.0` (asset sizes), and response headers from `https://usewaft.app/receive`, `/assets/index-*.js` and `/wasm/waft_web_bg.wasm`.
