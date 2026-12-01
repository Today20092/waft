# Waft

Peer-to-peer file sending: Tauri 2 shell, React UI, one Rust core on iroh. Terms are defined in `GLOSSARY.md`; decisions live in `docs/adr/`.

## Licence (hard rule)

Waft is MIT OR Apache-2.0 (ADR 0002). `alt-sendme` / DashBeam is AGPL: read it to learn behaviour, then write your own code. Paste only from permissive sources (iroh, iroh-blobs, sendme, LocalSend, shadcn/ui, animate-ui, Base UI/coss) and credit them in a comment. The owner's own UI, already carried over, is the one exception.

## Off-limits paths

The brand thread owns `docs/brand/`, `README.md` and `src-tauri/icons/`. Read them; leave them unedited and unstaged. Stage explicit paths (`git add <path>`), never `git add -A` or `git add .`.

## Module map

- `crates/waft-core`: the core. `Core` (in `lib.rs`) is the facade and the only public entry. Modules: `transfer`, `contacts`, `nearby`, `outbox`, `history`, `settings`; `net` holds the iroh endpoint; `platform` holds the `Platform` and `Storage` seams. No Tauri.
- `crates/waft-web`: wasm-bindgen wrapper of the core for the browser, plus the browser adapters.
- `src-tauri`: thin shell: one typed command per `Core` method, one `CoreUpdate` event, desktop/Android adapters.
- `src/core`: the UI's only door to the core: `bindings.ts` (generated), `WaftClient`, Tauri and wasm adapters, React hooks. Screens import from `@/core`.
- `src/routes`, `src/components/sections`: screens and their sections (the owner's UI).
- `src/components/ui`: coss/Base UI registry components. Re-pull with `pnpm dlx shadcn@latest add @coss/<name>`; icons use Phosphor.

## Deep modules

Keep each module's interface small and its behaviour inside (see ADR 0003). The UI never retries, persists or orders core state: Outbox retries, History records itself from Transfer events, Settings persists itself. A new seam needs a second real adapter; otherwise call the code directly. Mark unbuilt paths `// TODO(waft): …` and return `CoreError::Unimplemented`.

## Typed bridge

Rust types are the source of truth. After changing a `Core` method, a command or any type crossing the bridge:

1. Add or update the command in `src-tauri/src/lib.rs` (`specta_builder`) and the same name in `crates/waft-web/src/lib.rs` (`call`).
2. Run `pnpm bindings` to regenerate `src/core/bindings.ts`, and commit it.

No string event names, no `Result<_, String>`.

## Releases

`package.json` holds the version. `tauri.conf.json` reads it; `Cargo.toml` and `Cargo.lock` hold copies. Change it only with `node scripts/release.mjs set <version>`; `pnpm test` fails when they drift. Versions start at 0.8.0 and look like `X.Y.Z` or `X.Y.Z-rc.N`. There is no nightly channel.

To cut a release (the owner's call): Actions → **Cut release** → run on `main` with the version, without `v` (`gh workflow run release.yml -f version=0.8.0-rc.1`). Add `-f dry_run=true` to build without pushing or releasing. The workflow:

1. builds the Windows installers (NSIS and MSI; NSIS only for a pre-release, because MSI takes numeric versions), the Android APK and AAB, and the macOS and Linux packages (`package.yml`, which CI runs too: a universal .dmg, an AppImage and a .deb, each launched by `scripts/smoke-*.sh`);
2. commits the version bump, if any, and pushes it with the tag `v<version>`;
3. opens a draft release with the files and generated notes. Check it, then publish it.

If `main` moves during the run, the push is rejected: run it again. If it fails after pushing the tag, delete the tag (`git push origin :refs/tags/v<version>`) and run it again. An rc and its final release share an Android version code, so Google Play accepts only one of them.

Signing uses repo secrets only: `WAFT_KEYSTORE_BASE64` (`base64 -w0 <keystore>`), `WAFT_KEYSTORE_PASSWORD`, `WAFT_KEY_ALIAS`, `WAFT_KEY_PASSWORD`. If any is missing, the Android files are built unsigned and the release notes say so. Windows installers and Linux packages are always unsigned, and the macOS app is ad-hoc signed and not notarized (signing isn't set up).

## Build and test

Set these first; C: is short on space and one target dir is shared:

```sh
export CARGO_TARGET_DIR=C:/Users/User/.cache/waft-target CARGO_PROFILE_DEV_DEBUG=line-tables-only CARGO_INCREMENTAL=0
```

- Rust tests: `cargo test --workspace`
- Rust lint: `cargo fmt --all --check` and `cargo clippy --workspace --all-targets -- -D warnings`
- Shell: `cargo check -p waft`
- Browser core: `cargo clippy -p waft-web -p waft-core --target wasm32-unknown-unknown -- -D warnings` (no `--all-targets`: test dependencies don't build for wasm). ring needs clang: `CC_wasm32_unknown_unknown="C:/Program Files/LLVM/bin/clang.exe"`, `AR_wasm32_unknown_unknown="C:/Program Files/LLVM/bin/llvm-ar.exe"`.
- Browser build: `pnpm build:wasm` (or `pnpm build:web`) needs `wasm-bindgen` CLI **0.2.130**, matching the `wasm-bindgen` crate. A copy is at `C:/Users/User/.cache/waft-tools/bin/wasm-bindgen.exe`: `export WASM_BINDGEN=C:/Users/User/.cache/waft-tools/bin/wasm-bindgen.exe`. Delete `public/wasm` afterwards; it is build output.
- UI: `pnpm lint`, `pnpm typecheck`, `pnpm test`
- App: `pnpm tauri dev`. For a second instance on the same PC (two-device tests), run a debug build with `WAFT_DATA_DIR=<empty folder>`: it gets its own state and device key and skips the single-instance guard.

Tauri test binaries can't start on Windows (no app manifest), which is why bindings export from a bin, not a test.

## Android

App ID `app.usewaft.android`; the Gradle project is `src-tauri/gen/android`. Needs JDK 21 (`JAVA_HOME`), the Android SDK with NDK, the Rust targets (`rustup target add aarch64-linux-android armv7-linux-androideabi i686-linux-android x86_64-linux-android`) and, on Windows, Developer Mode (the Tauri CLI symlinks the `.so` into `jniLibs`).

Set these as well as the variables under Build and test (Git Bash; use the NDK version installed under `ndk/`, CI pins 28.2.13676358):

```sh
export ANDROID_HOME="$(cygpath -m "$LOCALAPPDATA")/Android/Sdk"
export NDK_HOME="$ANDROID_HOME/ndk/28.2.13676358"
```

- Debug APK, all four ABIs: `pnpm tauri android build --debug --apk`. Add `--target aarch64` (phones) or `--target x86_64` (emulator) to build one ABI.
- It lands in `src-tauri/gen/android/app/build/outputs/apk/universal/debug/app-universal-debug.apk`, whichever targets you pick.
- Install: `adb install -r <apk>`.
- Version name and code come from `version` in `src-tauri/tauri.conf.json` (the Tauri CLI writes `app/tauri.properties`; code = major × 1000000 + minor × 1000 + patch).
- Afterwards delete the Gradle output under `src-tauri/gen/android`: `app/build`, `app/src/main/jniLibs`, `build`, `buildSrc/build`, `buildSrc/.gradle` and `.gradle`. Leave the shared `CARGO_TARGET_DIR`. Don't `git clean -X` there: it also deletes `keystore.properties`.

### Release signing

`pnpm tauri android build --apk` writes to `.../apk/universal/release/`. It signs (`app-universal-release.apk`) when these are set, and otherwise writes `app-universal-release-unsigned.apk`:

- `WAFT_KEYSTORE_PATH` (absolute path)
- `WAFT_KEYSTORE_PASSWORD`
- `WAFT_KEY_ALIAS`
- `WAFT_KEY_PASSWORD`

Each is read from the environment, else from the same name in `src-tauri/gen/android/keystore.properties` (git-ignored; use forward slashes in paths). Check a signed APK with `"$ANDROID_HOME/build-tools/<version>/apksigner.bat" verify --print-certs <apk>`.

Never commit a keystore. Create the upload keystore only when the owner asks, outside the repo, and have the owner back it up (updates must be signed with the same key):

```sh
keytool -genkeypair -v -keystore <folder>/waft-upload.jks -alias waft-upload -keyalg RSA -keysize 4096 -validity 10000
```
