# Android

Read this before building, installing, signing or testing the Android app. App ID `app.usewaft.android`; the Gradle project is `src-tauri/gen/android`.

## Setup

Needs JDK 21 (`JAVA_HOME`), the Android SDK with NDK, the Rust targets (`rustup target add aarch64-linux-android armv7-linux-androideabi i686-linux-android x86_64-linux-android`) and, on Windows, Developer Mode (the Tauri CLI symlinks the `.so` into `jniLibs`). Set these as well as the variables in `AGENTS.md` → Build and test (Git Bash; use the NDK version under `ndk/`, CI pins 28.2.13676358):

```sh
export ANDROID_HOME="$(cygpath -m "$LOCALAPPDATA")/Android/Sdk"
export NDK_HOME="$ANDROID_HOME/ndk/28.2.13676358"
```

## Build, install, test on a phone

`scripts/android-debug.sh` does each step; run it instead of raw `adb`/Gradle commands. `WAFT_DEVICE=<serial or ip:port>` picks the phone when several are attached.

| Step      | Does                                                                        |
| --------- | --------------------------------------------------------------------------- |
| `build`   | debug APK for phones (`aarch64`)                                            |
| `install` | goes to the home screen, then `adb install -r`                              |
| `run`     | force-stops, launches, prints the pid                                       |
| `logs`    | streams the app's logcat (follows its uid across restarts) to `.waft-logs/` |
| `shot`    | screenshot, shrunk to 720 px wide, path printed: read that file             |
| `pull`    | the app's own log, crash dumps and a screenshot                             |

- All four ABIs: `pnpm tauri android build --debug --apk`; `--target x86_64` for the emulator. The APK lands in `src-tauri/gen/android/app/build/outputs/apk/universal/debug/app-universal-debug.apk` whichever targets you pick.
- The version name comes from `version` in `src-tauri/tauri.conf.json`, and the code from its `bundle.android.versionCode`, which `node scripts/release.mjs set` writes: major × 10^7 + minor × 10^4 + patch × 100 + rc, with 99 for a final release so it sorts after its release candidates (`docs/releasing.md`).
- Afterwards delete the Gradle output under `src-tauri/gen/android`: `app/build`, `app/src/main/jniLibs`, `build`, `buildSrc/build`, `buildSrc/.gradle` and `.gradle`. Leave the shared `CARGO_TARGET_DIR`. `git clean -X` there also deletes `keystore.properties`, so delete those folders by name.

## Waft Dev beside the real Waft

**Waft Dev** is a debug build that installs beside the owner's Waft: package `app.usewaft.android.dev`, named "Waft Dev", with its own data, device key and pairings. Use it for phone tests that must not touch the real install.

**Get it.** CI builds one for phones (arm64) on `main` and on every PR that changes the app. A PR has a comment that links the newest; for `main`, or by hand:

```sh
gh run download <run id> -n waft-dev -D waft-dev    # waft-dev.apk and its latest.json
adb install -r waft-dev/waft-dev.apk
```

A PR that changes only docs, the website or `services/api` has none: use `main`'s. CI keeps the file for 90 days.

**Build it yourself** with `WAFT_DEV=1`, which every step of `scripts/android-debug.sh` takes:

```sh
WAFT_DEV=1 scripts/android-debug.sh build
WAFT_DEV=1 WAFT_DEVICE=<serial> scripts/android-debug.sh install   # then run, logs, pull
```

Rebuild without `WAFT_DEV` before installing an ordinary debug build: both write the same APK path, and Cargo rebuilds the shell when the variable changes.

**Read it.** `WAFT_DEV=1 scripts/android-debug.sh logs` streams its log and `pull` copies its log file. Its WebView opens in DevTools ([Device gotchas](#device-gotchas)).

**Test an update.** Waft Dev checks only the feed pasted in Settings → Developer, a section no other build has. A CI build's version is `<version>-dev.<run number>`, so a later run updates an earlier one:

1. Install the `waft-dev` of an older run.
2. Download a newer run's `waft-dev` and serve its folder: `python -m http.server 8000 -d waft-dev`. The phone must reach this computer (same Wi-Fi, or Tailscale).
3. In Waft Dev, paste `http://<computer's address>:8000/latest.json` in Settings → Developer and tap Save. An unreadable feed says why there.
4. Settings → About offers the newer version. Tap **Update** and answer Android.

Any feed shaped like the release's works; `url` may be relative to it. An empty field turns updates off. Use a network you trust, or Tailscale: over plain `http`, someone on the same network can swap the feed and the APK, and anyone can sign one. A feed that names the real Waft's APK fails: Waft Dev may only replace itself.

**What differs from Waft:**

- Debug only: Gradle refuses a release task with `WAFT_DEV=1`. `scripts/check-waft-dev.sh` checks the package, name and Developer section of both built APKs in CI.
- Its own signing key, `app/waft-dev.p12`, in the repo so that any build can update any other. The key is public: it proves nothing about who built an APK, so don't add Waft Dev to your real My devices. A Waft Dev from before this key has to be uninstalled first (`adb uninstall app.usewaft.android.dev`), which deletes its data.
- No push: `google-services.json` registers only the real package, so Waft Dev builds without Firebase and never offers Wake by push; its presence service runs whenever it has Contacts or is discoverable.
- No production links or counts: it drops the `https://usewaft.app` App Links (`assetlinks.json` names only the real app), never asks the release feed and never sends the daily count.
- Still shared with Waft: the launcher icon, the `waft://` scheme (Android may ask which app opens a link) and the received-files folder in Downloads. Feedback and crash reports still go to api.usewaft.app when sent.

## On an emulator

Check routine changes on an emulator and leave the owner's phone for what needs one: Nearby, the camera, Samsung's own behaviour, speed. CI's `android-smoke` job does the same on API 34, and uploads its log and screenshot.

1. Create a device once (Android Studio's Device Manager, or `avdmanager create avd -n waft -k "system-images;android-34;google_apis;x86_64"`). `"$ANDROID_HOME/emulator/emulator" -list-avds` lists what exists.
2. Start it in the background: `"$ANDROID_HOME/emulator/emulator" -avd <name> -no-window -no-audio -no-snapshot-save`. Drop `-no-window` to watch it. Wait until `adb -s emulator-5554 shell getprop sys.boot_completed` prints `1`.
3. `WAFT_TARGET=x86_64 scripts/android-debug.sh build`, then `scripts/android-debug.sh smoke`: it installs and launches the app, and fails with the crash log if the app dies, restarts or panics within 30 s.
4. Use the other steps with `WAFT_DEVICE=emulator-5554`, so a phone that is also attached is left alone. `smoke` does this by itself.
5. Shut it down: `adb -s emulator-5554 emu kill`.

**Bluetooth between two emulators** (ADR 0025): emulators on one PC hear each other over simulated Bluetooth. Start two AVDs with `-port 5554` and `-port 5556`, give each 3 GB (`hw.ramSize=3072`), install Waft on both, and in each turn on Settings → Find phones over Bluetooth. Simulated radios prove the messages, not range, timing or a phone maker's behaviour.

Kotlin unit tests (after a build): `./gradlew :app:testUniversalDebugUnitTest -x rustBuildUniversalDebug` in `src-tauri/gen/android`.

## Device gotchas

- **Samsung kills Waft on install while it is in front** (#45). `install` presses Home first for this reason.
- **A phone VPN breaks Nearby.** Under a full-tunnel VPN (the owner's test phone runs Tailscale, which also carries their remote session: leave it on), Android refuses multicast, so mDNS and LocalSend discovery fail with EPERM, and LAN traffic goes through the tunnel, so control messages can lag 30–90 s (#44). Treat Nearby failures and slow pairing on that phone as the VPN until shown otherwise.
- **Wireless debugging works over Tailscale**: `adb connect <phone tailscale IP>:<port>`, the port shown on the phone's Wireless debugging screen (it changes).
- **Debug builds expose WebView DevTools**: `adb forward tcp:9333 localabstract:webview_devtools_remote_<pid>`, then call `window.__TAURI_INTERNALS__.invoke(...)`. Release builds have none; drive them with `adb shell input tap`/`keyevent` and `shot`.
- **Screenshots need the phone unlocked**; ask the owner. In Git Bash, prefix `adb shell` commands that take `/sdcard/...` paths with `MSYS_NO_PATHCONV=1`.
- **The photo picker shows the owner's personal files.** Test pickers with files you pushed yourself (`adb push`).
- **A second desktop instance** for two-device tests needs `WAFT_DATA_DIR=<empty folder>` (a debug build keeps its WebView2 profile there too); add `--remote-debugging-port` through `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS` to drive it.

## Background service

`PresenceService` is one foreground service with two types. `connectedDevice` keeps the endpoint reachable while the device has Contacts or is discoverable, unless push can wake it (below). `dataSync` is added only while a Transfer runs (core `Platform::keep_alive`), with a partial wake lock (6 h timeout as a safety net) and a high-perf Wi-Fi lock so transfers continue with the screen off. Android 15+ allows `dataSync` 6 h a day, and resets that when Waft comes on screen; `onTimeout`, or a start Android refuses with `ForegroundServiceStartNotAllowedException`, drops the type and the locks until Waft is next on screen.

A send pauses only while Waft is off screen and this service doesn't carry it: Android refused it, or its daily time ran out (`BackgroundState::transfer_uncovered`, #886). The receiver then waits 10 minutes for the rest before it calls the receive failed.

While a Transfer runs, the service's notification moves from the hidden "Ready to receive" channel to "Transfers in progress" (low importance: a status bar icon, no sound) and shows the title and a progress bar. The shell sends it from each `CoreEvent::Transfer`, at most once a second (`android::show_progress`). On Android 16 it asks to be a Live Update (`EXTRA_REQUEST_PROMOTED_ONGOING`, `POST_PROMOTED_NOTIFICATIONS`). In Needs attention or Off the bar stays anonymous. In All transfers a separate notification reports the result while Waft is away.

Play Console: each type needs a declaration under App content → Foreground service permissions, with a short video. Declare `FOREGROUND_SERVICE_CONNECTED_DEVICE` (reachable by the user's own devices and contacts) and `FOREGROUND_SERVICE_DATA_SYNC` (user-started file transfers between devices). `WAKE_LOCK` needs no declaration.

## Swiped away from Recents

The core, `PresenceService` and the process outlive the window (#751). Four pieces make that work:

- **`lib.rs` refuses the exit** Tauri asks for when its last window closes, and answers `RunEvent::ActivityRequested` with a new window when Waft is opened again. Without that window the screen stays blank. Its label is `main<activity id>`, since the old window can still be closing; `capabilities/` therefore allow `main*`.
- **Plugins load once per process.** `WaftPlugin` moves to the new Activity in `onResume`, and `MainActivity` hands it the intent that opened it.
- **`MainActivity.onDestroy` destroys the WebView.** Tauri doesn't, and a page left running would take shares meant for the new one.
- **`MainActivity` handles Back** (#901). Tauri's `AppPlugin` does too, but only for the first Activity it loaded with. Without this, Back closes a reopened Waft from any screen. `node scripts/android-back-check.mjs` checks it on an emulator, and CI runs that after `smoke`. On the Android 17 emulator use Waft Dev for it. That emulator counts shared memory wrongly, and WebView 141 to 154 crashes on such a count when Android asks a background app for memory back, so the ordinary build's process ends soon after its window closes (#912). Waft Dev's service spares it that request, and WebView 155 has the fix.

When no service runs (nobody may send to this phone, or Wake by push is on), Android may still end the process. To test, press Home, then `adb shell am stack remove <task id>` (from `dumpsys activity activities`); `pidof` must give the same process afterwards, and a send must arrive.

## When the Keystore fails

The device key is encrypted in the preferences file `keyring-default`, with a key of the same name in Android's Keystore. Waft never takes a failure for a first run (#906), because a new device key makes it another device to every contact:

- **The Keystore fails for a moment:** Waft shows why and closes. The next start uses the same key.
- **The key or the file is gone for good:** Waft offers "Start as a new device", which deletes what is left of both. When both turn out to be there, it deletes nothing: Android 11 and older also call a key missing when the Keystore fails for a moment. Android also reports a file it can't read as empty, so a passing read error looks like this too: the message says to restart the phone first.
- **It never worked on this phone:** the device key stays in a file in the app's data folder.

To cause each on an emulator image without Google Play (`adb root` works there): `adb shell stop keystore2` and `start keystore2`; delete `shared_prefs/keyring-default.xml`; or keep a copy of that file, run `pm clear` and put it back.

## Shares and Direct Share

`ShareTargets.kt` reads what another app shares and publishes My devices and favourites to Android's share sheet. Two things are easy to break:

- **Android hands the old intent back** when it recreates a killed Waft. `MainActivity` drops it, or a favourite would get the same files twice.
- **Share sheet icons are 108 dp of art with the middle 72 dp shown.** The whole picture goes in that middle.

Android keeps lasting access to at most 512 files and folders an app (128 before Android 11), then drops the oldest without a word. So Waft renews its folders before it keeps newly picked files, and at each start gives back what no saved document mentions (`release_unused_access` in `android.rs`, #726). To see them: `adb shell dumpsys activity permissions`.

To test a share with adb, pass the file as `-d` too, or Android grants no read access: `am start -a android.intent.action.SEND -t image/jpeg -d <uri> --eu android.intent.extra.STREAM <uri> --grant-read-uri-permission -n <package>/app.usewaft.android.MainActivity`. Add `--es android.intent.extra.shortcut.ID contact:<id>` for a favourite. Several files need a real app such as Files.

## Transfer notifications

The core queues transfer starts and ends separately from progress, so a burst of progress cannot displace a result. The shells tell the core whether Waft is in view (`Core::set_in_view`) and draw what it asks for (`crates/waft-core/src/notify.rs`, planned in `notify/alerts.rs`; `src-tauri/src/notifications.rs`). An unanswered offer, file clash, pairing or My devices request gets one alert when you leave Waft. Coming back or answering elsewhere clears it.

Android and iOS post through their own `PhoneNotifications` adapters. Android builds the public preview and private body together. Its private `NotificationTapActivity` accepts immutable notification intents. It queues taps until the native library loads. Android spaces posts 350 ms apart across all tags. A mandatory foreground-service start or a privacy replacement takes a slot immediately. Hide names replaces the progress title even when many results are waiting. The scheduler gives results priority and keeps the latest pending update per tag. A tap consumes just its displayed revision.

Both phones buffer the action until the core starts. On restart Waft checks previously issued delivery alerts against History and reposts any that still need action. This can repeat a dismissed reminder if the phone died after queuing a correction. A new window can recover a destination for up to 60 seconds, until the route or dialog renders. A body tap selects the question in Waft, opens People for My devices, or opens the latest History row in a batch.

Each button carries its transfer and the question it was shown for, and the core checks both (`Core::answer_question`), so an old Accept or Replace does nothing to a newer question, also after a restart. Decline holds for 5 s in the core. Undo appears in Waft when it opens, or in the same alert while away. If Android killed the process, a question from its old session has expired. Reopening lets the sender offer again. The new question needs a fresh answer.

|                                | Android                               | Windows, macOS                                                | iOS, Linux            | Browser                  |
| ------------------------------ | ------------------------------------- | ------------------------------------------------------------- | --------------------- | ------------------------ |
| Buttons                        | Yes, each opens Waft                  | Yes, while the toast is on screen                             | Yes                   | None: a click opens Waft |
| Tap elsewhere                  | Opens the question, People or History | Opens the History row                                         | Opens the History row | Opens the History row    |
| Alert taken away when answered | Yes                                   | No: the toast can't be withdrawn, so each question shows once | Yes                   | Yes                      |
| Several from one contact       | One, updated in place                 | A new toast with the total                                    | One, updated in place | One, updated in place    |

Chrome on Android refuses notices from a page, so there only the app itself shows them.

To test, keep Waft in the background: send from a second device, Decline from the shade, Undo, then Accept; the transfer must complete and the sender must never show Declined. **Not yet checked on a phone** (#222, #588), including whether Android brings Waft forward on a button tap, which would hide the "Declined" notification behind the in-app sheet.

On a locked screen set to hide sensitive content, a core notification shows its title alone (who and what: "Photo received from Laptop"), never the file names in its body. The title-only version is part of the first post. There is no delayed repost after an answer. Keep file names and a stranger's own name out of titles. Settings → Hide names in notifications goes further: no names, file names or texts anywhere in a notification, locked or not. **Not yet checked on a phone.**

## Push wake-up

With Wake by push on and Google Play services present, the service runs only during transfers and for two minutes after a push wake (ADR 0016). When a push arrives, `WakeService.kt` calls `nativeWake` to redial Contacts and hold the service. If the core is gone or Android refuses the service, it shows one "Something is waiting for you" alert when both switches and Android allow it. Opening Waft clears that alert and the update reminder. A push has no sender or transfer ID. The reminder may appear alongside a specific alert so a second sender is never silenced by the first. `app/google-services.json` (public client IDs of the `waft-play-publisher` Firebase project) configures Firebase Messaging.

- Test with Waft swiped away, not force-stopped: Android delivers no FCM message to a force-stopped app until it is opened again.
- The Worker side is `services/api/src/push.ts`; the Play data-safety form must mention the FCM token sent to api.usewaft.app.

## Offline network

Settings → Send without Wi-Fi, or "No Wi-Fi?" under Nearby, starts a local-only hotspot on Android 8 or later. On Android 10 and later, if Android cannot start it, Waft tries a [Wi-Fi Direct group](https://developer.android.com/develop/connectivity/wifi/wifip2p) with a fresh random name and password. Either way, scan the standard Wi-Fi QR code with the other device’s camera, stay connected when warned there is no internet, then open Waft and send from Nearby. Stop network removes the hotspot or the group Waft created. A permission denial ends the request. Android 13 and later ask for Nearby devices. Earlier versions ask for location and need Location switched on. On [Android 17](https://developer.android.com/privacy-and-security/local-network-permission), Waft also requests local network access when starting a network. The phone joining by camera needs local network access in Waft too.

A phone joining by QR may keep mobile data as its default route. On Android, Waft [binds its own process](https://developer.android.com/reference/android/net/ConnectivityManager#bindProcessToNetwork(android.net.Network)) to the local Wi-Fi before opening sockets. This applies when there is one Wi-Fi network with a private gateway, Android has not validated internet access and no VPN or captive portal is present. Waft releases the route when the network goes away, gains internet, the default changes or the window closes. Other apps keep their normal route. This also applies to other offline Wi-Fi networks that meet those conditions.

To force Wi-Fi Direct on a phone that supports both modes, install Waft Dev and launch it with this debug-only extra. Then tap Start network. A normal launch restores automatic selection.

```sh
adb shell am start -S -W -n app.usewaft.android.dev/app.usewaft.android.MainActivity --ez waftForceWifiDirect true
```

**Test record**

- 2026-12-06, Galaxy S25. The local-only hotspot started alongside Wi-Fi, the QR code decoded to the live name and password, and Stop removed `swlan0`. Hosting only.
- 2026-12-26, two Android 15 emulators running Waft Dev. The emulator refused the local-only hotspot with error 2. A Wi-Fi Direct group worked. We decoded the QR image and joined with Android’s Wi-Fi command. With mobile data off, each side sent 64 MiB and the host also sent a folder with two files, one nested. With the fallback forced and the joining phone still using mobile data by default, the joiner sent 12 MiB and received 18 MiB. Waft reported local transfers and all received files matched their source SHA-256 hashes. Stop removed the group and its network interface. Switching Wi-Fi off outside Waft also closed the QR view.
- 2026-12-26, Android 17 host and Android 15 receiver on emulators, mobile data off. We removed the host’s local network permission first. Start network requested it, the forced Wi-Fi Direct group started, and Android 15 joined from the decoded QR image. Each device sent a 66,706-byte JPEG into Waft with Android’s Share action, selected the unpaired phone on Send and accepted the offer on the other phone. Both SHA-256 hashes matched. After the host sent, reopening Settings showed the same network. Stop removed the group.
- **Still to test on hardware for #250.** Use the S25 as host and a second Android phone. Repeat with mobile data off and on, using the camera to join. Test both the normal hotspot and forced Wi-Fi Direct. Check transfers both ways, the nested folder, and cleanup after Stop.

### Send without scanning a code

Two Android phones running Android 10 or later can set up an [offline transfer](adr/0025-peer-link-over-bluetooth.md) themselves. Both people turn on **Find phones over Bluetooth** in Settings and keep Waft open. Under **Who can find me**, choose **Everyone** for an unpaired phone. **Contacts only** lets paired phones find each other without showing their profiles to strangers. **No one** hides the phone. Pairing still needs a shared network or another pairing method.

Select the phone and send. The sender creates a temporary network and gives its password only to the phone whose device key it checked. Android asks the receiver to connect. Accept the connection and then answer Waft’s file offer as usual. Android 12 and later ask for Nearby devices to use Bluetooth. Android 10 and 11 require location permission to scan. On Android 10 to 12 the Wi-Fi step also needs location permission and Location switched on. Waft does not request coordinates. A denied Bluetooth permission leaves the QR option available.

The sender waits for an address on its new interface before it hands over the connection. The receiver requests the exact protected network with [WifiNetworkSpecifier](https://developer.android.com/reference/android/net/wifi/WifiNetworkSpecifier.Builder), without asking for internet access. It binds Waft to that network before asking iroh to refresh its sockets. The address the sender gave must match the router or, on Android 11 or later without a default route, the DHCP server. Wi-Fi setup times out, including a stalled address assignment. Waft releases its request and binding when the link ends. Android decides whether to restore a previous network. Keep any VPN running. Its rules can prevent a local connection.

### Bluetooth transfer checks

2026-12-26, Waft Dev on Android 15 emulators with simulated Bluetooth and Wi-Fi. We used the app’s normal commands and approved the Android connection dialogs. No physical phones were attached.

- With mobile data off and no saved Wi-Fi, two unpaired phones discovered each other. Each sent a 66,706-byte JPEG and a 500,236,472-byte video. All four received files matched their source SHA-256 hashes. Both the local-only hotspot and Wi-Fi Direct carried transfers. No QR code was used.
- With mobile data still the receiver’s default, the JPEG arrived intact over the temporary Wi-Fi. After a separate send, the receiver rejoined its original saved Wi-Fi. No temporary network was saved.
- A test VPN routed all of Waft Dev’s IPv4 and IPv6 traffic and allowed the app to select another network. The JPEG arrived with the same hash. The VPN stayed active throughout. This does not test a VPN that forbids local connections.
- A receiver using a third phone’s offline Wi-Fi with mobile data on switched to the sender’s network and received the JPEG with the same hash. The previous network remained saved.
- Denying Bluetooth access still allowed a QR transfer. Cancelling the Android dialog or cancelling at the sender while the dialog was open removed the request and hotspot. Cancelling a 64 MiB send after 2 MiB left no file in Downloads. Mobile data stayed available.
- After pairing on a shared network, we removed that network and used Contacts only. Each phone saw the other as reachable over Bluetooth. An unpaired third phone saw neither. Both phones sent a matching JPEG, including a reply in the opposite direction. Two overlapping sends, a JPEG and a 64 MiB file, completed on separate Wi-Fi Direct groups. Both hashes matched. Two sends started back to back also completed with matching hashes.
- Closing the receiver from Recents during a file offer released its Wi-Fi request while the process stayed alive. The sender took down the network after its connection timed out. We reopened the receiver and sent photos both ways.

We repeated the test through the screens on unpaired Android 15 and 17 emulators, with mobile data off and no saved networks.

- Both phones shared the JPEG into Waft from Android and picked the other phone, marked **Unpaired**, on Send. One Android Wi-Fi prompt needed **Try again**. Both files matched.
- Android 17 hosted the Wi-Fi group but initially blocked the offer. Requesting local network access with Wi-Fi permission fixed that failure. Revoking and granting Bluetooth permission again on both phones restarted discovery without an app restart.
- We picked the 500,236,472-byte video in Files on Android 17, accepted it on Android 15, then picked that saved copy and sent it back. Both downloads had the same SHA-256 as the original. After each send both phones left Wi-Fi, had no saved networks and had empty Outboxes. The QR sheet could not read the temporary network’s credentials.

We also installed an optimized ARM64 APK signed for local testing on the Android 15 and 17 emulators. Bluetooth discovery was off initially. After opting in, we sent the JPEG both ways. Android 17 requested local network access at Wi-Fi setup. Both saved files matched and neither emulator retained the temporary network.

An Android 9 emulator reported Bluetooth discovery as unsupported and could still start and stop its QR hotspot through the native commands. Its bundled WebView could not render the app. On an Android 10 emulator without Bluetooth LE, using WebView 124, Settings disabled the switch and explained the hardware requirement. After granting location access while using Waft, we started and stopped both the normal hotspot and a forced Wi-Fi Direct group. Both QR codes matched the active credentials. The Android 15 emulator could not see either Android 10 network, so this only verified hosting and cleanup on Android 10.

**Hardware checks still open for #574, #575 and #576.** Repeat on the Galaxy S25 and a second Android 10+ phone. Use a third unpaired device to check Contacts only. Check that disabling discovery hides the phone, test declining and cancelling, and repeat with mobile data or the existing VPN enabled. Check both phones’ original connections after each send. Record models, Android versions, file sizes and hashes. Keep existing VPN and saved network settings intact.

## Release signing

`pnpm tauri android build --apk` writes to `.../apk/universal/release/`. It signs (`app-universal-release.apk`) when these are set, and otherwise writes `app-universal-release-unsigned.apk`: `WAFT_KEYSTORE_PATH` (absolute), `WAFT_KEYSTORE_PASSWORD`, `WAFT_KEY_ALIAS`, `WAFT_KEY_PASSWORD`. Each is read from the environment, else from the same name in `src-tauri/gen/android/keystore.properties` (git-ignored; forward slashes in paths). Check a signed APK with `"$ANDROID_HOME/build-tools/<version>/apksigner.bat" verify --print-certs <apk>`.

The keystore lives outside the repo and the owner backs it up: every update must be signed with the same key. Create the upload keystore only when the owner asks:

```sh
keytool -genkeypair -v -keystore <folder>/waft-upload.jks -alias waft-upload -keyalg RSA -keysize 4096 -validity 10000
```

`site/public/.well-known/assetlinks.json` holds the release key's fingerprint for App Links; add Play's app-signing key there if Play re-signs.

### Native debug symbols

The AAB carries the native libraries' function names, so Play Console shows readable crash reports and doesn't warn that symbols are missing. Three things must agree: `debugSymbolLevel` and `ndkVersion` in `app/build.gradle.kts`, the NDK the workflows install, and `CARGO_PROFILE_RELEASE_STRIP=false` in `release.yml` (Gradle strips the libraries after it has copied the names). A release fails if any ABI lacks its symbols.

### Play signing key vs the GitHub APK key (issue #265)

What the repo knows: `docs/play/README.md` records that on 2026-12-05 the owner uploaded Waft's own keystore to Play ("Use existing app signing key"), so Play's app-signing key has the same fingerprint as the GitHub APK (`…E7:BD:91`, the one in `assetlinks.json`). That means a GitHub APK can update a Play install and the other way round, with no uninstall, and `assetlinks.json` needs no second entry.

Not verified by an agent (no Play Console access): compare App integrity → App signing → "App signing key certificate" SHA-256 in Play Console with `apksigner verify --print-certs` of a GitHub APK. Until someone does, treat the README note as the owner's word, not a check. If they differ, add Play's fingerprint to `assetlinks.json` and tell GitHub APK users on the site's download section to pick one channel.

### After an APK update

`UpdatedReceiver` (`ACTION_MY_PACKAGE_REPLACED`) posts "Waft was updated, open it" when presence was on (`PresenceService.wanted`, written by `setBackgroundService`). It does not start `PresenceService`: Android 12+ allows that start from this broadcast, and Android 15 blocks only `BOOT_COMPLETED` receivers from some types, but the Rust core starts only with the Activity, so a service alone would advertise a phone nobody can reach. Fully unattended return needs the core to start without the Activity; not built.

It also posts "Waft was updated, open it" after an update Waft installed itself (`SelfUpdate` records that it started one), because Android doesn't reopen the app it replaced.

Obtainium installs (`dev.imranr.obtainium*`) skip the update check and toast, like Play installs.

### In-app updates (issue #523)

Only the APK may install packages. `app/build.gradle.kts` merges `app/src/selfUpdate/AndroidManifest.xml`, which asks for `REQUEST_INSTALL_PACKAGES`, into every build except a bundle (a Gradle task starting with `bundle`, which is how `tauri android build --aab` builds the AAB for Play). Play doesn't allow an app it distributes to update itself, and restricts that permission, so the AAB must never have it. The release workflow reads both built manifests and fails if the APK lacks the permission or the AAB has it.

An update (`src-tauri/src/updater.rs`, `SelfUpdate.kt`): Rust downloads the APK the feed names into the app cache, checks its SHA-256 hash, and calls `installApk`. Without the permission, Kotlin first opens Android's "Install unknown apps" setting for Waft and goes on when the user comes back (some Android versions restart the app when the permission changes; then the user taps **Update** again). Kotlin writes the APK into a `PackageInstaller` session and commits it; `InstallResultReceiver` shows Android's confirm screen when Android asks for it, and reports how the session ended. The APK is deleted after every attempt, so a damaged or refused download is never installed later.

When the confirm screen appears: Android 12 and later skip it only when the app asks to (`setRequireUserAction(USER_ACTION_NOT_REQUIRED)`, which Waft always does), declares `UPDATE_PACKAGES_WITHOUT_USER_ACTION` (in the same APK-only manifest), and is the installer of record of the package it updates. Without that permission, Android shows the confirm screen on every update; the S25 test on Android 17 showed this. An APK installed from a browser or file manager has that app as its installer, so Waft's first in-app update shows the confirm screen. After it, Waft is the installer of record, so later updates install without it. Android 11 and older always show it, and Android can still ask in other cases (for example when the user turned the permission off again); then the update works the same way with the confirm screen.

Google Play Protect can step in after the confirm screen. For an APK it hasn't seen before (each new release, until enough phones have scanned it), it asks to "Scan app" or "Install without scanning", and the second choice asks for the screen lock. The install waits until the user answers; **Don't install app** ends the session as a failure, so Waft shows the failed row with **Try again**. Waft can't skip this screen. Testing on a phone, pick **Install without scanning** so a test build isn't uploaded to Google.
