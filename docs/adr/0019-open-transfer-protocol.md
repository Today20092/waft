# 0019: An open, neutral peer-to-peer transfer protocol (`peerdrop`) alongside `waft/control/1`

Status: superseded by ADR 0022 (2026-12-16). Accepted 2026-12-12.

## Context

Waft already talks to LocalSend v2.2 (LAN) and Magic Wormhole v1 (short codes), and accepts bare `iroh-blobs` (`sendme`) tickets on receive (ADR 0009). Primary-source research ([p2p-transfer-protocols-landscape.md](../research/p2p-transfer-protocols-landscape.md)) found that no open, multi-app file-transfer protocol exists on iroh above pull-only `iroh-blobs` (`/iroh-bytes/4`): every iroh app with discovery, push offers, or pairing defines a private, incompatible ALPN — including Waft's `waft/control/1` (`crates/waft-core/src/wire.rs`).

Opening `waft/control/1` directly would tie third-party apps, CLIs, and embedded senders to Waft's internal product model (Contacts, My Devices, Synced rules, Drop folders, Sealed sends, Holders, and an `iroh-blobs` store) and create brand friction for independent apps. At the same time, people want to transfer files end-to-end across LAN and the internet — including from browsers and lightweight tools — without central servers or twenty incompatible apps.

Meanwhile, transport pipes like Tailscale's `tailcat` (Go/WireGuard/DERP + browser WASM) solve NAT traversal in other language ecosystems. Embedding Go + WireGuard inside Waft would duplicate iroh (ADR 0009), so Waft keeps iroh as its sole native transport — while designing the open protocol's wire layer cleanly above the transport so other stacks can bind it too.

## Decision

Define and support **`peerdrop`** — a minimal, neutral, serverless peer-to-peer file-transfer protocol specified in [peerdrop-v1.md](https://github.com/Today20092/peerdrop/blob/main/docs/protocol/peerdrop-v1.md) — spoken by Waft alongside `waft/control/1`.

1. **Two-layer, single-data-plane design:**
   - **Layer 1 (transport-agnostic wire protocol):** One bidirectional control stream (big-endian `u32` length-prefixed UTF-8 JSON, unknown fields ignored) plus raw unidirectional data streams for file bytes — no `iroh-blobs` store required. Supports files, directory trees, short UTF-8 text drops, selective accept, byte-offset resume that checks the whole file, a trailing BLAKE3 digest on every file so senders still stream in a single pass, both push (`Offer`) and pull (`Fetch`), and clean cancellation.
   - **Layer 2 (iroh v1 binding — Waft's native transport):** QUIC bi-stream 0 for control + uni-streams for file data, ALPN `/peerdrop/0` during prototyping and `/peerdrop/1` on v1 freeze, capability negotiation in `Hello` (an `Offer` sent without one uses only the baseline), neutral privacy-preserving mDNS (`_peerdrop._udp.local.`) with encrypted QUIC `Probe`, and serverless `peerdrop://` URIs carrying `EndpointAddr` + optional access token. Browser send and receive work over iroh WASM without buffering whole files in memory. Other ecosystems (Tailcat, raw TLS/TCP, WebRTC) can define their own Layer 2 binding over the exact same Layer 1 wire messages.
2. **Tiered trust and internet abuse protection:**
   - **LAN:** When Waft's Discoverability is `everyone`, unknown `peerdrop` peers can probe and send offers that always prompt the user.
   - **Internet:** Unsolicited offers from unknown peers are refused by default. Internet senders must present a **revocable scoped Capability Token** (proved afresh in each session; grants either sending to one folder or fetching one share; `ask` or `auto-accept`, with optional expiry or max uses), a **paired peer key** (optional PAKE pairing extension), or target an explicitly open receive session.
   - **Optional extensions:** Interactive PAKE pairing (SPAKE2 + 6-digit compare) and serverless PAKE short-code rendezvous (ephemeral rendezvous key via pkarr/Mainline DHT, zero custom server). Web fallback URLs remain app-level wrappers outside the spec.
3. **Waft integration (ADR 0003 & ADR 0009 boundaries):**
   - `Nearby` (`crates/waft-core/src/nearby.rs`) lists non-Waft `peerdrop` peers in the existing Nearby list using their advertised app name, without exposing protocol jargon. When two Waft devices see each other on both services, Waft deduplicates them and upgrades to `waft/control/1` so Contacts, My Devices, Holders, Drop folders, and `iroh-blobs` stay intact.
   - `Transfer` (`crates/waft-core/src/transfer/carrier.rs`) implements `peerdrop` behind its private carrier seam.
   - Revocable App Tokens live in one focused management view rather than adding a second protocol tab.
4. **Open licensing and standalone graduation:**
   - The specification and golden conformance fixtures are **CC0-1.0** (or **MIT OR Apache-2.0**), and reference code is **MIT OR Apache-2.0** (ADR 0002).
   - Incubate the spec, golden wire fixtures, a small zero-UI Rust protocol crate, and a minimal reference CLI in this repository first while proving interop against `waft-core`, structured to extract cleanly into a standalone neutral repository once `/peerdrop/1` freezes.

## Consequences

- Any CLI, editor, agent, browser tab, or third-party sharing app can implement a send-only `peerdrop` client in a few hundred lines on top of `iroh` (or a future transport binding) without adopting `iroh-blobs` or Waft's internal state model.
- `waft/control/1` stays free to evolve for Waft-specific features without breaking external implementers.
- Waft runs a second lightweight mDNS advertisement (`_peerdrop._udp.local.`) only when Discoverability is `everyone` and registers one additional ALPN handler on its existing iroh `Router` — no second network stack, no new daemon, and no central server.
- Two peers on _different_ Layer 2 transports (e.g., an iroh peer and a Tailcat-only peer) still cannot connect directly without a common transport or bridge; Layer 1 guarantees shared wire semantics, tests, and tooling across transports, while the iroh binding provides the immediate cross-app wire baseline.
- LocalSend v2.2 and Magic Wormhole v1 remain Waft's carriers for existing ecosystems (ADR 0009); `peerdrop` complements rather than replaces them.
- Version 1 was frozen on 2026-12-13 (#597). A change that breaks a version 1 peer needs a new version number and ALPN. Pairing and short codes are only reserved names in the specification, not parts of version 1.
