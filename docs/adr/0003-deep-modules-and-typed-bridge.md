# 0003: Deep modules behind one facade, and a generated typed bridge

Status: accepted (2026-12-01)

## Context

In the earlier app Waft replaces, behaviour leaked into the UI (the UI ran the Outbox, kept history, parsed colon-encoded progress strings) and commands returned `Result<_, String>`. Every shell had to repeat that logic.

## Decision

- `waft-core` is split into deep modules (Transfer, Contacts, Nearby, Outbox, History, Settings) with small interfaces. The core owns persistence, retries and ordering. `Core` is the only facade the shell and browser build call.
- Seams exist only where something varies by platform: `Platform` (secrets, notifications, keep-alive; file sources and sinks later) and `Storage` (files natively, localStorage in the browser).
- Every module publishes into one event stream (`CoreEvent`); list-shaped modules publish whole snapshots.
- The bridge is generated from Rust types with tauri-specta: commands, a typed `CoreError`, and one `CoreUpdate` event. The wasm build exposes the same command names, and the UI talks to both through one `WaftClient` interface in `src/core`.

## Consequences

- The UI is a view: hooks load once and follow events.
- Adding a command means touching three places (Core, the Tauri command list, the wasm `call` match) and regenerating `bindings.ts`. ADR 0010 keeps these hand-written rather than generated. `src/core/wasm-adapter.test.ts` checks that the wasm match has every command and reads each argument by its generated name, so arguments can't be swapped, and CI fails when `bindings.ts` is stale.
