---

name: run-waft
description: Launch Waft (web build, desktop app, a second desktop instance, Android) and prove a change works before calling it done. Use when running, screenshotting or verifying a UI, transfer, core or phone change.
---

# Run and verify Waft

Prove each change by running it, then say in the PR what you ran and what you didn't.

## Which proof for which change

| You changed                                       | Run                                                                                          | Proof                                                                                     |
| ------------------------------------------------- | -------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------- |
| A screen, section or component                    | `pnpm e2e:gallery`                                                                           | Screenshots of every `/__ux` state, light and dark, phone and desktop, in `test-results/` |
| A new screen state                                | Add it to `src/ux-prototype/flows.tsx`, then `pnpm e2e:gallery`                              | The test finds states from the gallery; it needs no change                                |
| Pairing, sending or receiving through the UI      | `pnpm build:wasm --dev` (see below), then `pnpm e2e:transfer`                                | Two browsers pair and send a file; the received bytes match                               |
| Core behaviour (`crates/waft-core`)               | `cargo test -p waft-core <name>`                                                             | Loopback tests in `tests_network.rs`: two or three Cores over the `Core` interface        |
| Size, a dependency, speed, or how devices connect | `pnpm bench <groups> --compare origin/main` (`docs/performance.md`)                          | The before-and-after table in the PR; the Bench workflow also comments it                 |
| The Tauri shell or a desktop-only path            | `pnpm tauri dev`, plus a second instance (below) for two-device behaviour                    | Your own screenshots; `docs/testing/transfer-matrix.md` lists rows nobody automated       |
| Android                                           | `scripts/android-debug.sh` (read `docs/android.md`); its `shot` step takes small screenshots | Screenshots and the saved logs                                                            |
| iOS                                               | Push; CI's `iOS` workflow builds for the Simulator and uploads screenshots (`docs/ios.md`)   | The workflow's screenshot artifact                                                        |

Before calling any change done, run `pnpm check:all`: it runs the gallery test, and builds the browser core for the transfer test (then deletes it).

## Launching

- **Gallery test, first run:** `pnpm exec playwright install chromium` once per machine. Open a failing shot in `test-results/<test>/<view>-<theme>/<flow>-<state>.png`; `trace.zip` next to it opens with `pnpm exec playwright show-trace`.
- **Web build:** `pnpm dev:web` builds the browser core in debug and serves it with `vite --host` on port 1420; `/__ux` is the gallery. The browser core needs `wasm-bindgen` CLI 0.2.130 (`export WASM_BINDGEN=C:/Users/User/.cache/waft-tools/bin/wasm-bindgen.exe`) and the shared `CARGO_TARGET_DIR` from AGENTS.md. `pnpm build:wasm` builds it alone. Delete `public/wasm` when you finish: it is build output.
- **Desktop app:** `pnpm tauri dev`.
- **Second desktop instance on the same PC:** a debug build started with `WAFT_DATA_DIR=<empty folder>` gets its own state and device key and skips the single-instance guard.
- **Driving desktop windows (Windows):** build once with `pnpm tauri build --debug --no-bundle`, then start the exe with `WAFT_DATA_DIR` and `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=<port>`, a port each. Playwright's `chromium.connectOverCDP` then clicks and screenshots the real window, and `window.__TAURI_INTERNALS__.invoke('list_history')` reads the core. After killing an instance, end its leftover `msedgewebview2` processes (their command line names the data folder), or the next start can't open its window.
- **Android:** `scripts/android-debug.sh` builds, installs and launches a debug APK; its `logs` step streams logcat until stopped, `shot <path>` saves a screenshot. `smoke` checks on an emulator that the app starts and stays up (`docs/android.md`, "On an emulator").

## Limits to know

- Browsers have no LAN path: the transfer test goes through n0's public relay, so it needs internet. A red run with "the invite link has no relay address yet" means the relay was unreachable.
- The gallery renders screens with fixed data, not the core. It proves layout and states, not behaviour.
- The Playwright web server is the Vite dev server on port 4317. Locally it reuses one already running there.
