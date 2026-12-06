# UI sounds and haptics for Waft

Question: how can Waft add playful UI sounds (taps, toggles, send and receive moments) across WebView2, WKWebView, Android System WebView and the web build, plus haptics for outcomes on phones? What does Waft already have, what is in the hyperframes sound library, and which approach fits the architecture?

Researched 2026-12-06 against Waft `main` at `df187bb`, wry 0.58.2 and tauri-runtime-wry 2.13.0 (from `Cargo.lock`), `@tauri-apps/plugin-haptics` 2.4.2, howler 2.2.4, use-sound 5.0.0 and zzfx 1.4.0 (npm registry). Sources are primary: Waft and wry source, plugin source on GitHub, MDN and its browser-compat-data, W3C, Chrome, Android, Apple and Material docs, and licence pages. Nothing was played on a device; **unverified** marks claims that need a device check.

**Short answer:** Waft has no audio or haptics code yet, but it has the right hooks. Add one small `src/lib/sounds.ts` that plays about six short CC0 Kenney sounds through one shared `AudioContext`, and a `<UiSounds />` component in `RootLayout` that maps core events to sounds, as `moodFor` already maps them to Waftling moods. Add `@tauri-apps/plugin-haptics` (MIT OR Apache-2.0) for phone-only outcome haptics. Add two settings to the core, `sounds` and `haptics`. Don't add howler or use-sound. Don't ship anything from Sonniss or Pixabay.

## 1. What Waft already has

### Audio and haptics: none

- `rg` over `src/`, `src-tauri/` (including the Android Kotlin under `src-tauri/gen/android`), `crates/`, `package.json` and the Cargo manifests for `AudioContext`, `new Audio(`, `howler`, `use-sound`, `navigator.vibrate`, `haptic`, `Vibrator`, `playSoundEffect` and `.wav/.mp3/.ogg` finds no audio or haptics code and no sound assets.
- The only hit is the iOS notification permission request, which asks for `.sound` so OS notifications can ring (`src-tauri/ios/Sources/WaftPlugin.swift:83`).
- No haptics plugin is installed. The Tauri plugins are clipboard-manager, dialog, log, notification and opener, plus autostart, single-instance and updater on desktops only (`src-tauri/Cargo.toml:39-60`). npm has the matching guest packages and no audio library (`package.json`).
- OS notifications already play the system sound for an offer when Waft isn't in front (`src-tauri/src/platform.rs:441`, `src/core/browser-host.ts:138`). In-app sounds must not double these sounds.

### Hooks that sounds can reuse

- **Core events.** `CoreEvent` carries every event to the UI (`crates/waft-core/src/event.rs:24-57`): `IncomingOffer`, `PairRequest`, `Questions`, `PairWaiting`, `Contacts`, `Transfer(TransferEvent)` and more.
- **Transfer changes** (`crates/waft-core/src/transfer.rs:268-302`): `Started { direction }`, `Progress`, `Recipient { state }`, `LinkReady`, `WormholeCodeReady` and `Finished { outcome }`. `RecipientState` is `Waiting | Connecting | Transferring | Done | Declined | Failed` (`transfer.rs:186`). `TransferOutcome` is `Completed | Cancelled | Expired | Declined | Failed` (`transfer.rs:197`).
- **A ready template.** `moodFor(event)` in `src/components/waftling/reactions.ts:6-19` already turns events into moods: `incomingOffer` gives `excited` (but not while a decline waits out its undo window), an incoming `pairRequest` gives `happy`, a finished `completed` gives `love` and a finished `failed` gives `surprised`. A `cueFor(event)` for sounds and haptics should copy this function and its test (`reactions.test.tsx`).
- **Subscribing.** `useCoreEvents(listener)` (`src/core/react.tsx:71`) and `useSettings()` (`react.tsx:122`).
- **App-wide mount point.** `ThemeSync` in `src/components/layouts/RootLayout.tsx:20-31` reads settings and applies them with no UI. A `UiSounds` sibling fits next to it (`RootLayout.tsx:62`).
- **Motion.** `src/components/motion/` (sliding number, text morph, shimmer), springs in `src/lib/motion.ts`, button press scale in `src/index.css:142-146`, and `<MotionConfig reducedMotion="user">` (`RootLayout.tsx:65`). See `motion-libraries.md`. Sounds should start on the same frame as the press animation.
- **Waftling.** The mascot reacts to events (`useReactions`, `reactions.ts:30`), and the user switches this on or off in Face Studio (`src/components/sections/FaceStudio.tsx:313-317`). It only runs on the Me screen (`src/routes/me.tsx:54`).

### Where a toggle goes

- `Settings` lives in the core and persists itself (`crates/waft-core/src/settings.rs:64-99`). It is `#[serde(default)]` (`settings.rs:63`), so a new `bool` field loads cleanly from old saved settings. The closest precedent is `notifications: bool` (field `:71`, default `true` at `:115`, patch `:140`, apply `:258`).
- The Settings screen lists toggles as data (`src/routes/settings.tsx:441-471`). `wakeByPush` shows how a platform-only toggle is written (`IS_ANDROID ? [...] : []`, `:462`). Platform flags live in `src/lib/platform.ts:7-9`.
- Steps for a new field: Rust `Settings` and `SettingsPatch`, then `pnpm bindings` to regenerate `src/core/bindings.ts`, then fixtures in `src/core/core.test.tsx:16-27` and `src/routes/settings.test.tsx:60-64`, then i18n keys in `src/i18n/en.ts` (near `:501`).

### Brand and tone

- `docs/brand/BRAND.md:18-20`: "Calm, airy and friendly." It has no sonic-branding guidance, and `docs/brand/` holds no audio. Sounds should be soft and short (plucks, glassy ticks, soft pops), not bleeps or chimes. Picking them is a brand decision, so ask the brand thread (an open question).
- `docs/research/motion-libraries.md` covers animation only. It says nothing about sound.

### Moments and what fires them

| Moment                       | Where it fires                                                                                                                                        |
| ---------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------- |
| Button tap                   | `[data-slot="button"]` in `src/components/ui/button.tsx`; press style at `src/index.css:142`                                                          |
| Toggle                       | `src/components/ui/switch.tsx`, used by the Settings rows (`settings.tsx:441`) and Face Studio                                                        |
| Send started                 | `sender.send(...)` in `src/routes/send.tsx:167`; core `Transfer { change: started, direction: "send" }`                                               |
| Transfer done                | `Transfer { change: finished, outcome: completed }`; per recipient `recipient { state: done }`                                                        |
| Transfer failed              | `finished { outcome: failed }` or `recipient { state: failed }`                                                                                       |
| Declined, cancelled, expired | `finished { outcome: declined, cancelled or expired }`; per recipient `recipient { state: declined }`                                                 |
| Incoming request             | `IncomingOffer` (not when `declined`), then `Questions`; sheet `src/components/sections/IncomingRequestSheet.tsx`                                     |
| Decline and undo             | Undo button `src/components/sections/CorePrompts.tsx:190` (`prompts.undoDecline()`); the decline waits 5 s before the sender hears (commit `6423107`) |
| Pair request                 | `PairRequest { incoming: true }`                                                                                                                      |
| Pairing done                 | No dedicated event. `PairWaiting` shows the code, and `Contacts` then gains an entry. Toasts in `AddContactSheet.tsx:272-287` (open question)         |
| Link or code ready           | `linkReady`, `wormholeCodeReady`                                                                                                                      |
| Copy                         | `src/components/sections/CopyButton.tsx`                                                                                                              |

## 2. The hyperframes sound library

`C:\Users\User\Documents\hyperframes` holds three separate sets.

### a. `shared/assets/sfx-library`: the main library (a junction to `E:\SoundLibrary`, git-ignored)

The README there lists the sources and licences. It has about 3,480 files and takes 40 GB, most of it Sonniss WAVs plus a CLAP model cache.

| Folder                      | Contents                                                                                                                                                                                                                                                                                    | Licence                                                                                                                          | Can Waft ship it?             |
| --------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------- | ----------------------------- |
| `kenney/interface-sounds`   | 100 OGG, 1.1 MB: `click_001-005`, `tick_*`, `select_001-008`, `switch_001-007`, `toggle_001-004`, `pluck_001-002`, `drop_001-004`, `glass_001-006`, `confirmation_001-004`, `error_001-008`, `question_*`, `open/close_*`, `maximize/minimize_*`, `back_*`, `bong_001` (about 4-21 KB each) | CC0 1.0 (`kenney/interface-sounds/License.txt`: "free to use in personal, educational and commercial projects", credit optional) | **Yes**                       |
| `kenney/ui-audio`           | 52 OGG, 547 KB: `click1-5`, `mouseclick1`, `mouserelease1`, `rollover1-6`, `switch1-38`                                                                                                                                                                                                     | CC0 (`kenney/ui-audio/License.txt`)                                                                                              | **Yes**                       |
| `kenney/impact-sounds`      | 130 OGG: `impactSoft_*`, `impactGlass_light_*`, `impactWood_light_*`, footsteps and more                                                                                                                                                                                                    | CC0 (`kenney/impact-sounds/License.txt`)                                                                                         | **Yes**                       |
| `sonniss-gdc/2024`, `/2026` | 609 and 347 WAV (27.5 GB+ and 7.47 GB+), including a Rogue Waves "Kawaii UI" pack (`takes/CARTOON/POP/...KawaiiUI...wav`)                                                                                                                                                                   | Sonniss GDC bundle licence                                                                                                       | **No** (see below)            |
| `takes/<UCS category>/`     | Every take cut from the above and renamed, e.g. `takes/USER INTERFACE/{ALERT,CLICK,DATA,...}`: 34 files, 4 of them Kenney                                                                                                                                                                   | Same as the source                                                                                                               | Only the Kenney-derived takes |

- **Sonniss is out.** Apps may _use_ the sounds "synchronized within the Licensee's project", but the licence forbids supplying them "as files", "whether ... unmodified, modified or re-designed" ([sonniss.com/gdc-bundle-license](https://sonniss.com/gdc-bundle-license/), clauses c and d). Waft's repo is public and MIT/Apache, so committing the files would supply them as files to anyone, under a licence Sonniss never granted. hyperframes' own note says the same: "Don't commit Sonniss or Fairlight files to shared folders" (`references/tools/sound-effects.md:74`).
- **Kenney CC0 is clean.** CC0 waives all rights, so the sounds can live in an MIT/Apache repo and binary. CC0 isn't one of the code licences in `deny.toml`, but that file covers Cargo crates, not assets. Precedent for a credited third-party asset: `public/emoji/LICENSE` and `src/assets/fonts/OFL.txt`. Add `public/sounds/LICENSE.txt` naming Kenney and CC0 (optional, but good provenance).

### b. `.agents/skills/media-use/audio/assets/sfx` (an identical copy is in `.claude/skills/...`)

- 21 MP3s (`click`, `click-soft`, `pop`, `chime`, `ping`, `sparkle`, `notification`, `error`, `whoosh*` and more), with durations in `manifest.json`. Several are long for UI: `chime` is 2.5 s and `notification` 2.46 s.
- The licence is the Pixabay Content License (`CREDITS.md`). It forbids distributing content "on a Standalone basis ... in substantially the same form" ([pixabay.com/service/license-summary](https://pixabay.com/service/license-summary/)). Raw files in a public repo are standalone copies. **Don't ship these.** Provenance is also thin: there are no per-file source URLs.

### c. `projects/waft-beta-promo/assets/sfx`

- 10 OGGs made for the Waft promo video. `tap-a/b`, `pop-a/b/c`, `impact` and `whoosh-a` are Kenney CC0. `whoosh-b/c` and `riser` are Sonniss (`projects/waft-beta-promo/assets/CREDITS.md`), and the exact takes weren't recorded.
- Re-copy the Kenney ones from (a), whose provenance is clear.

### Kenney sounds that fit "calm, airy, playful" (audition first)

| Use                     | Candidates (interface-sounds unless noted)                                       |
| ----------------------- | -------------------------------------------------------------------------------- |
| Tap on a primary button | `click_002`, `tick_002`, `select_001`; ui-audio `click3`                         |
| Toggle on and off       | `toggle_001` / `toggle_002`, or `switch_002` / `switch_003`                      |
| Send started            | `pluck_001`, `drop_002`, or a soft whoosh: impact-sounds `impactSoft_medium_000` |
| Transfer done           | `confirmation_001` or `glass_002`                                                |
| Incoming request        | `question_001` or `glass_004` (only when Waft is in front)                       |
| Failed                  | `error_004` (short, soft); avoid the harsh `error_00x`                           |
| Decline or undo         | `back_001` / `minimize_007` for a decline, `maximize_007` for an undo            |

## 3. How to play short UI sounds

### Web Audio API vs `HTMLAudioElement`

- **Use Web Audio.** Decode each file once into an `AudioBuffer`, then for every play create a new `AudioBufferSourceNode` → `GainNode` → `destination` and `start()` it. Sounds can overlap, and they start on the audio clock, with no per-play network or decode cost. `AudioContext` is in Chrome 35, Edge 12, Firefox 25 and Safari/iOS 14.1 ([BCD AudioContext](https://github.com/mdn/browser-compat-data/blob/main/api/AudioContext.json)). `baseLatency` and `outputLatency` let you measure the delay; `outputLatency` only arrived in Safari 18.4 (same file).
- An `HTMLAudioElement` per sound works for one-off sounds but can't overlap one element, and each `play()` returns a promise that autoplay rules can reject ([Chrome autoplay](https://developer.chrome.com/blog/autoplay)).

### Autoplay rules

- **Browsers (the web build).** An `AudioContext` created before a user gesture "will be created in the 'suspended' state, and you will need to call `resume()` after the user gesture"; Web Audio has been covered since Chrome 71 ([Chrome autoplay](https://developer.chrome.com/blog/autoplay)). Firefox lets audio contexts play only after [sticky activation](https://developer.mozilla.org/en-US/docs/Glossary/Sticky_activation) ([MDN Autoplay guide](https://developer.mozilla.org/en-US/docs/Web/Media/Guides/Autoplay)). So on the web build, create the context lazily, and `resume()` it on the first `pointerdown` or `keydown`. An incoming-offer sound before any tap will be silent; that is acceptable.
- **Tauri webviews.** wry's `autoplay` attribute defaults to `true` (`wry-0.58.2/src/lib.rs:759,882`), and tauri-runtime-wry 2.13.0 doesn't override it (no `autoplay` in its source). wry then:
  - passes `--autoplay-policy=no-user-gesture-required` to WebView2 (`wry-0.58.2/src/webview2/mod.rs:349-350`),
  - sets `mediaTypesRequiringUserActionForPlayback = None` on WKWebView (`wkwebview/mod.rs:434-437`),
  - sets `setMediaPlaybackRequiresUserGesture(false)` on Android (`android/main_pipe.rs:208-213`, `android/kotlin/RustWebView.kt:25`). Android's own default is `true` ([WebSettings](https://developer.android.com/reference/android/webkit/WebSettings#setMediaPlaybackRequiresUserGesture(boolean))).

  So the desktop and Android apps can play an event sound with no prior tap. **Unverified:** whether WKWebView also lets a Web Audio context (not only media elements) start without a gesture. Keep the same `resume()`-on-gesture code everywhere, so it costs nothing to be wrong.
- **CSP.** `tauri.conf.json:25-35` sets `default-src 'self'` and no `media-src`, so audio from the app's own origin (`/sounds/*.ogg` under `public/`) loads, and `fetch` passes under `connect-src 'self'`. `data:` and `blob:` audio URLs would be blocked. Synthesised sounds need nothing.

### iOS silent switch and the audio session

- The W3C Audio Session draft gives an `AudioContext` the default type `ambient`: "mixable with other types of audio" ([w3c.github.io/audio-session](https://w3c.github.io/audio-session/), §3.1 and §6.1). `navigator.audioSession` is in Safari 16.4 only, and is experimental ([BCD Navigator.json](https://github.com/mdn/browser-compat-data/blob/main/api/Navigator.json)).
- Apple's `AVAudioSession.Category.ambient`: "audio from other apps mixes with your audio. Screen locking and the Silent switch ... silence your audio" ([Apple docs](https://developer.apple.com/documentation/avfaudio/avaudiosession/category-swift.struct/ambient)).
- **Inference, unverified on device:** Web Audio UI sounds in WKWebView are muted by the silent switch and don't stop the user's music. Apple's HIG asks for exactly that: in silent mode people "want to silence nonessential sounds, such as keyboard clicks, sound effects", and "the system volume always governs the final output" ([HIG: Playing audio](https://developer.apple.com/design/human-interface-guidelines/playing-audio)). Don't set `navigator.audioSession.type = "playback"`.

### Android system "Touch sounds"

- Native `View.playSoundEffect` plays "only ... if sound effects are enabled by the user" ([View](https://developer.android.com/reference/android/view/View#playSoundEffect(int))). Web Audio in the WebView ignores that setting.
- If Waft should follow it, `WaftPlugin.kt` could read `Settings.System.SOUND_EFFECTS_ENABLED` once. That is a small optional addition, so it is listed under open questions.

### Libraries

| Option                                                      | Licence | Size                                                                        | Maintenance                                                   | Fit                                                                                                                                                                                    |
| ----------------------------------------------------------- | ------- | --------------------------------------------------------------------------- | ------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| [howler.js](https://github.com/goldfire/howler.js) 2.2.4    | MIT     | 9.7 kB gzip ([bundlephobia](https://bundlephobia.com/package/howler@2.2.4)) | Last release Sept 2023; repo pushed Nov 2025; 419 open issues | Web Audio with HTML5 fallback, sprites, and a silent auto-unlock on first touch (`Howler.autoUnlock`, [docs](https://github.com/goldfire/howler.js#autounlock)). More than Waft needs. |
| [use-sound](https://github.com/joshwcomeau/use-sound) 5.0.0 | MIT     | "<1kb ... ~10kb loaded async" (README), depends on howler ^2.2.4            | Release Feb 2025                                              | One Howl per hook call, `soundEnabled`, `volume`, `interrupt`, `sprite` options. Per-component hooks don't suit sounds driven by core events.                                          |
| [ZzFX](https://github.com/KilledByAPixel/ZzFX) 1.4.0        | MIT     | "Less than 1 kilobyte when compressed" (README)                             | Release Oct 2026                                              | Synthesises sounds from a parameter array: no files, no licence question. It sounds game-like, so it needs tuning to sound "airy".                                                     |
| Hand-rolled Web Audio                                       | n/a     | about 40 lines                                                              | ours                                                          | The decode-once / play-many pattern above. Fits the project rule against adding a dependency for a few lines.                                                                          |
| Tauri-side (Rust `rodio`)                                   | n/a     | native                                                                      | n/a                                                           | Not needed: one web path covers every shell and the web build.                                                                                                                         |

### UX guidance

- **Material** sorts UI sounds into hero sounds, which "occur infrequently" and "should be applied in consistent ways", and primary UX sounds, which play often and so "should be suitable for being played often (without feeling annoying or redundant)" ([Material 2: Applying sound to UI](https://m2.material.io/design/sound/applying-sound-to-ui.html)). For Waft, the hero sound is a completed transfer. Taps and toggles are primary sounds: make them very quiet, or leave them out.
- **Apple HIG** (as quoted above): respect silent mode and the system volume, and treat UI sounds as nonessential.
- **Reduced motion is not a sound preference.** `prefers-reduced-motion` and `MotionConfig reducedMotion="user"` cover movement only; no media query covers sound. Sound needs its own user toggle.
- Practical rules:
  - Never play a sound on hover or on every button. Keep each sound under about 300 ms, at a gain of about 0.2-0.4.
  - Don't play a sound when `document.visibilityState === "hidden"`. The OS notification already rang (`platform.rs:441`).
  - Throttle to one sound per kind per about 100 ms. A send to five recipients finishes five times.

## 4. Haptics (phones only)

### What `@tauri-apps/plugin-haptics` offers

- **Package.** Version 2.4.2, MIT OR Apache-2.0 (npm). It is not a Waft dependency today.
- **API** (`plugins/haptics/guest-js/index.ts`, [repo](https://github.com/tauri-apps/plugins-workspace/tree/v2/plugins/haptics)):
  - `vibrate(duration)`
  - `impactFeedback('light' | 'medium' | 'heavy' | 'soft' | 'rigid')`
  - `notificationFeedback('success' | 'warning' | 'error')`
  - `selectionFeedback()`
- **Platforms.** Android ✓, iOS ✓, Windows, macOS and Linux ✗ ([README](https://github.com/tauri-apps/plugins-workspace/blob/v2/plugins/haptics/README.md)). On desktop every command is a no-op that returns `Ok` (`plugins/haptics/src/desktop.rs`). The README warns: "There are no standards/requirements for vibration support on Android, so the `feedback` APIs may not work correctly on more affordable phones."
- **iOS** maps the calls to `UIImpactFeedbackGenerator`, `UINotificationFeedbackGenerator` and `UISelectionFeedbackGenerator`; `vibrate` uses `CHHapticEngine` when the hardware supports it (`ios/Sources/HapticsPlugin.swift:17-131`). These are the Taptic Engine's standard patterns. No Info.plist entry is needed.
- **Android** plays waveforms through `Vibrator`/`VibratorManager` (`VibrationEffect.createWaveform`, `android/src/main/java/HapticsPlugin.kt:90-138`). Its own manifest declares `android.permission.VIBRATE` (`android/src/main/AndroidManifest.xml`), which merges into Waft's APK. VIBRATE is a normal permission (no runtime prompt). Waft's `minSdk = 24` (`src-tauri/gen/android/app/build.gradle.kts:37`) is covered: the plugin falls back below API 26.
- **Setup:**
  - Register `tauri_plugin_haptics::init()`.
  - Add `haptics:allow-notification-feedback`, `haptics:allow-impact-feedback` and `haptics:allow-selection-feedback` to `src-tauri/capabilities/default.json` ([permission table](https://github.com/tauri-apps/plugins-workspace/blob/v2/plugins/haptics/permissions/autogenerated/reference.md)). Leave out `allow-vibrate`; Waft has no use for raw buzzes.

### Catch: the Android system haptics setting

- `View.performHapticFeedback` plays only "if `isHapticFeedbackEnabled()` is true", i.e. it follows the user's system touch-feedback setting ([View](https://developer.android.com/reference/android/view/View#performHapticFeedback(int))). Android has matching constants: `CONFIRM` ("successful completion") and `REJECT` ("rejection or failure", both API 30) ([HapticFeedbackConstants](https://developer.android.com/reference/android/view/HapticFeedbackConstants)).
- The plugin calls `Vibrator` directly, so Waft's own `haptics` toggle is the only off switch on Android. **Unverified:** whether Android 13+ intensity settings still scale these vibrations, since the plugin passes no `VibrationAttributes`.
- An alternative with no new dependency: add one `haptic(kind)` command to Waft's existing `WaftPlugin.kt` (19 `@Command`s already, registered at `src-tauri/src/android.rs:22`) using `performHapticFeedback(CONFIRM/REJECT)`, plus a Swift twin in `WaftPlugin.swift`. That is more code than the plugin, but it follows the system setting. Open question.

### Limiting haptics to phone builds

- **Rust.** Put the plugin under `[target.'cfg(any(target_os = "android", target_os = "ios"))'.dependencies]` in `src-tauri/Cargo.toml`, mirroring the desktop-only block at `:55`. Register it under the same `#[cfg(mobile)]`.
- **Permissions.** The capability permissions must exist only where the plugin is compiled in. Use a separate `src-tauri/capabilities/mobile.json` with `"platforms": ["android", "iOS"]` (Tauri capability files take a `platforms` list). **Unverified** in this repo, which today has only `default.json`.
- **TS.** Call the plugin only when `IS_TAURI && (IS_ANDROID || IS_IOS)` (`src/lib/platform.ts`), and import it dynamically there so the web bundle never loads it. Screens can't import `@tauri-apps/*` (`pnpm lint`), so the call belongs in `src/core` (a `haptic(kind)` on the Tauri adapter, a no-op on the wasm adapter) or in a `src/lib` module that the lint rule allows.
- **Browser.** `navigator.vibrate` isn't in Safari or iOS at all ([BCD Navigator.json](https://github.com/mdn/browser-compat-data/blob/main/api/Navigator.json)) and needs sticky activation ([MDN](https://developer.mozilla.org/en-US/docs/Web/API/Navigator/vibrate)). The request is phones-only anyway, so skip it on the web build.

### Apple HIG on haptics

Use haptics "consistently", "to complement other feedback", "short haptics that complement discrete events", and "Make haptics optional. Let people turn off or mute haptics" ([HIG: Playing haptics](https://developer.apple.com/design/human-interface-guidelines/playing-haptics)).

### Waft events → haptics

| Event (`CoreEvent`)                                                    | Haptic                            | Notes                                                                |
| ---------------------------------------------------------------------- | --------------------------------- | -------------------------------------------------------------------- |
| `transfer` `finished { outcome: completed }`                           | `notificationFeedback('success')` | Once per transfer, not per recipient                                 |
| `transfer` `finished { outcome: failed }`                              | `notificationFeedback('error')`   |                                                                      |
| `transfer` `recipient { state: failed }` while others still run        | none                              | The transfer's final outcome covers it                               |
| `transfer` `finished { outcome: declined }` (my send was declined)     | `notificationFeedback('warning')` |                                                                      |
| `transfer` `finished { outcome: expired }`                             | `notificationFeedback('warning')` | Link or held send ran out                                            |
| `transfer` `finished { outcome: cancelled }`                           | none                              | The user did it                                                      |
| `incomingOffer` (not `declined`), app in front                         | `impactFeedback('medium')`        | When Waft is in the background, the OS notification already vibrates |
| `pairRequest { incoming: true }`, app in front                         | `impactFeedback('light')`         |                                                                      |
| Pairing done (`Contacts` gains an entry after `PairWaiting`)           | `notificationFeedback('success')` | No dedicated event yet (open question)                               |
| Accept, Decline or Undo tap in `IncomingRequestSheet`                  | `selectionFeedback()`             | Optional; tied to the user's own tap                                 |
| A `CoreError` shown to the user from a command (toast `type: 'error'`) | `notificationFeedback('error')`   | Only for errors from a user action                                   |

### Separate from sounds, or shared?

Keep two settings. A phone on silent still vibrates, and HIG asks for haptics to be optional on their own. Use `sounds: bool` everywhere and `haptics: bool` shown only on Android and iOS, like `wakeByPush` (`settings.tsx:462`). Both read the same `cueFor(event)` mapping, so one event table drives both.

## 5. Recommendation for Waft

Make the smallest change that fits ADR 0003 (the core owns state; the UI displays and asks).

1. **Core settings.** Add `sounds: bool` and `haptics: bool` to `Settings` and `SettingsPatch` (`crates/waft-core/src/settings.rs`). Because of `#[serde(default)]`, old saved settings load with the struct defaults. Then `pnpm bindings` and the test fixtures. There is no new seam and no new `Core` method: patching settings already exists.
2. **`src/lib/sounds.ts`** (about 40 lines, no dependency):
   - one lazy `AudioContext`, resumed on the first `pointerdown` or `keydown`;
   - `play(name)` fetches `/sounds/<name>.<ext>` once, decodes it, caches the `AudioBuffer`, and plays it through a `GainNode` at about 0.3;
   - it does nothing when the page is hidden, or when the same sound played less than 100 ms ago.

   Use about six Kenney CC0 files in `public/sounds/` with a `LICENSE.txt`. Transcode to `.m4a` or `.mp3` rather than OGG, since older WKWebView may not decode Ogg Vorbis (**unverified**; test it on iOS).
3. **`src/lib/haptics.ts`**, or `haptic(kind)` on `WaftClient`: phones only, with the plugin imported dynamically, gated as in section 4.
4. **`cueFor(event)`**, modelled on `moodFor` and with the same kind of test. A `<UiSounds />` component next to `<ThemeSync />` in `RootLayout` reads `useSettings()` and calls `play` and `haptic`.
5. **Taps.** Only a few UI points: the Send button, a Switch toggle, and Accept/Decline/Undo. Call `play('tap')` from their handlers, or once in `switch.tsx` and in the primary button variant. Never on hover. Keep the gain very low.
6. **Settings screen.** Add a "Sounds" toggle and, on phones, a "Haptics" toggle, under Notifications.

The first version can ship event sounds only: done, failed, incoming and send. That is about four files and one toggle. Add tap sounds after listening to them on a phone.

## Open questions

- **Defaults.** Are sounds on or off by default? Apple and Material treat UI sounds as nonessential, and many file apps start silent. Haptics on by default seems safer.
- **Sound choice.** Which Kenney takes match the "calm, airy" voice, and should the brand thread own the final picks (`docs/brand/` is theirs)?
- **Android touch sounds.** Should Waft skip sounds when Android's "Touch sounds" setting is off? That needs a small `WaftPlugin.kt` read.
- **Haptics route.** Use `plugin-haptics` (simple, ignores the Android system setting) or `performHapticFeedback` through `WaftPlugin` (more code, follows it)?
- **Pairing done.** Is the `Contacts` change after `PairWaiting` precise enough, or should the core send a pairing-done event?
- **Web build.** Should the web build play sounds at all? The first sound always needs a tap there.
- **Device checks.** Silent switch muting Web Audio in WKWebView, Web Audio autoplay without a gesture in WKWebView, Ogg decoding on iOS, and how the plugin feels on low-end Android phones.
