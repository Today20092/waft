# 0001: Tauri 2 shell, React UI, one Rust core on iroh

Status: accepted (2026-12-01)

## Context

Waft sends files between devices directly. It must run on Windows and Android first, in a browser alongside, and on iOS later, with one behaviour everywhere.

## Decision

- A **Tauri 2** shell for desktop and mobile, kept thin.
- A **React + TypeScript** UI (Vite, pnpm, Tailwind 4, coss/Base UI components), shared by every platform.
- **One Rust core crate**, `waft-core`, on **iroh** (and iroh-blobs when Transfer lands), with no Tauri dependency. It compiles natively for the shell and to wasm (`waft-web`) for the browser.
- Direct connections first (LAN, hole punching), relay fallback.

## Consequences

- Behaviour is written once, in Rust, and tested without a UI.
- The browser build is relay-only (browsers have no sockets) and can't do Nearby.
- iroh lessons carried forward: a send never fails because the relay timed out; Android calls `Endpoint::network_change()` on connectivity changes; with Discoverability off, mDNS stays listen-only; anything served on the long-lived endpoint gets a per-transfer guest list; one pkarr publisher.
