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
