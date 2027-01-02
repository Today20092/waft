# 0018: Offline iPhone sends through an iroh custom transport

Status: accepted (2026-12-07). Part of issue #253.

## Context

Two iPhones with no network can only reach each other over Apple peer-to-peer Wi-Fi (AWDL). An app can't host a hotspot on iOS, and iroh's own UDP sockets can't use AWDL. Network.framework can (`NWListener` and `NWConnection` with `includePeerToPeer`). iroh 1.6 has an `unstable-custom-transports` feature: the app gives the endpoint its own way to send and receive packets, and QUIC runs on top as usual (`docs/research/offline-phone-transfer.md`, §1.3 and §4).

## Decision

- **Pin iroh exactly** (`=1.7.0` since 2026-12-29) in `crates/waft-core`. The custom transport API is unstable and can change in any release. Before an iroh update, run `cargo test -p waft-core a_send_crosses_a_custom_transport_alone` and fix the transport if the API moved.
- **Step 1, the proof (done).** `a_send_crosses_a_custom_transport_alone` in `tests_network/discovery.rs` starts two Cores with no IP or relay transport, only an in-memory custom transport, and sends a 256 KiB file. It counts the bytes the transport carried. The feature is on for tests only (a dev-dependency), so the shipped core doesn't change. A test-only hook, `net::ENDPOINT_HOOK`, lets a test change the endpoint builder. There is no production seam yet (ADR 0003): the iOS transport will be its first real adapter.
- **Step 2, the iOS adapter.** The Swift side runs the Network.framework peer-to-peer listener and connections, with Bonjour to find nearby iPhones. The Rust side implements iroh's `CustomTransport` over them. It needs two real iPhones and the Apple developer account.

## What iroh 1.7 doesn't do

Step 1 found these limits. Step 2 must handle them:

- `Endpoint::addr()` and `watch_addr()` list only IP and relay addresses, and the endpoint publishes only those to address lookup. A custom transport must bring its own `AddressLookup`, as the test transport does. On iOS, Bonjour fills that role.
- So a Core with only the custom transport can't make an invite link: `net::dialable_addr` waits for an IP or relay address. The test sets the two Contacts by hand. Offline iPhones will need to pair through Nearby, or the link must carry the custom address.
- History calls every path that isn't IP `Relay` (`net::route_of`). A custom path needs its own label.

## Consequences

- Updating iroh is a deliberate change: the pin stops `cargo update` from moving it.
- The proof costs no new crates: `iroh-base`, `n0-watcher` and `noq-udp` already come with iroh.
- Wi-Fi Aware (iOS 26) can later use the same transport. It is not part of this work.
