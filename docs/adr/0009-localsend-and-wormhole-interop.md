# 0009: Talk to LocalSend and Magic Wormhole behind Nearby and Transfer

Status: accepted (2026-12-01). [ADR 0026](0026-peerdrop-first.md) supersedes where the adapters live.

Renumbered from 0005, which the pairing ADR also used.

## Context

People already send files with LocalSend (about 100k GitHub stars, on every platform) and Magic Wormhole (a code like `7-guitarist-revenge`). Waft should reach them without making the UI learn a second protocol, and without weakening the deep modules of ADR 0003.

The candidates and their licences:

- **LocalSend**: a documented REST protocol (v2.2): multicast discovery, HTTPS on port 53317. The app is Apache-2.0. The protocol repo has no licence, so we read it as a spec and write our own code.
- **Magic Wormhole**: the protocol docs and the Python reference are MIT. The Rust crate (`magic-wormhole.rs`) is EUPL-1.2, a copyleft licence that can't be relicensed as MIT OR Apache-2.0 (ADR 0002). We can't depend on it or copy from it.
- **Tailcat** (Tailscale, BSD-3): netcat over Tailscale's data plane. It does the same job as iroh (NAT traversal plus a relay fallback), is Go only, and has no file-sending app to talk to.

## Decision

Waft speaks LocalSend and Magic Wormhole. iroh stays the protocol for everything Waft-to-Waft.

The `Core` interface barely grows. The protocol choice lives inside the modules that already own discovery and transfers:

- **Nearby** finds devices over mDNS (Waft) and LocalSend multicast, and lists them in one list. `NearbyDevice` gains `app: waft | localSend`, so the UI can badge a device and offer Pairing only to Waft devices. `Recipient::Nearby { deviceId }` is unchanged: Nearby knows which protocol reaches each id.
- **Transfer** keeps one state machine (per-Recipient state, progress, conflicts, cancel, History) and has an internal seam for moving bytes, with three adapters: iroh-blobs, LocalSend and Wormhole. This seam is private to Transfer and doesn't cross the bridge.
- **Incoming LocalSend sends** use the existing incoming-offer event and `respond_to_offer`. They always ask, because a LocalSend device can't be a Contact.
- **Wormhole send** is a new `Recipient::Wormhole`. Its code arrives in an event, like a Link share's URL.
- **Wormhole receive** reuses `receive(Offer { ticket })`: Transfer recognises a code as well as a Waft link or a bare iroh ticket.
- **Discoverability** governs LocalSend too. With `everyone`, Waft announces itself to LocalSend and accepts its sends. With `contactsOnly` or `off`, the LocalSend listener is off. No new setting.

Code: both protocols were our own, written from the protocol documents, until #843 moved them to PeerDrop's [`peerdrop-localsend`](https://crates.io/crates/peerdrop-localsend) and [`peerdrop-wormhole`](https://crates.io/crates/peerdrop-wormhole) crates (MIT OR Apache-2.0). `transfer::carrier::localsend` and `transfer::carrier::wormhole` give those crates Waft's files and turn their reports into Transfer's; `localsend` runs the listener and keeps its certificate.

Tailcat is rejected: it would add a second data plane for the same job, a Go runtime, and no users to reach.

## Consequences

- Devices on other protocols get the basics: send, receive, progress, cancel, History. They don't get Contacts, the Outbox or resume.
- LocalSend runs on desktop and Android only, because the browser can't listen on a port or use multicast. The browser build reports it unavailable. Android needs a multicast lock, as mDNS already does.
- Wormhole in the browser needs the mailbox and transit relay over WebSocket; it starts as `TODO(waft)` returning `CoreError::Unimplemented`.
- Each protocol is a contract with another project. Each adapter has an interop test against the reference app (LocalSend CLI or `wormhole` from pip).
- Build order: LocalSend first (most users), then Wormhole.
