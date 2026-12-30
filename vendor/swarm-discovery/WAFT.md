# Vendored swarm-discovery

Copied from the crates.io release `swarm-discovery` 0.6.6 (https://github.com/rkuhn/swarm-discovery), licensed Apache-2.0 (see `LICENSE.Apache_2.0`). Examples, tests and repo tooling were left out. The doctest on `Discoverer` fails to build here, because its `if-addrs` dev-dependency was left out too.

Waft's patches, each marked "Changed by Waft" or "Added by Waft" in the source:

1. `src/receiver.rs`: the receive buffer holds 65,535 bytes instead of 1,472. Windows fails a receive that doesn't fit (error 10040) instead of truncating it, which stopped discovery for good.
2. `src/sender.rs`: the first PTR query goes out 10–30 ms after start instead of after a full `tau` (700–770 ms for `Discoverer::new_interactive`, which iroh's mDNS lookup uses). When our records first become ready, or their TXT attributes change, we announce them unsolicited (RFC 6762 §8.3) after 10–30 ms of jitter. Announcements are debounced (changes while one is scheduled join it) and keep at least 200 ms from the last announcement or answer. Tests: `sender::tests` and the "Added by Waft" tests in `src/lib.rs`.
3. `src/receiver.rs` ("Changed by PeerDrop"): services and addresses are read from the answers and the additionals alike. The cache-flush bit in their class is ignored. Upstream reads each from the one section its own sender uses and refuses that bit, so it never saw a peer that a standard DNS-SD responder, such as python-zeroconf, advertises. Test: `receiver::tests`.
4. `src/lib.rs`: on Windows, without a list of interfaces, discovery uses every IPv4 interface that is up instead of only the one with the lowest metric. With Tailscale on, that one was the tunnel, so Nearby found nothing on the Wi-Fi. It lists them when it starts; Waft restarts it when its addresses change (`run_address_watch` in `waft-core`).
5. `src/sender.rs`: an answer that arrives from several networks counts once. A device stays quiet when it has heard two others answer, and counted the same one twice. Test: `an_answer_heard_on_two_networks_counts_once`.
6. `src/receiver.rs`, `src/updater.rs` and `src/sender.rs`: [PeerDrop #220](https://github.com/Today20092/peerdrop/pull/220) limits a datagram to 32 services and 64 addresses per peer. The table keeps the 256 most recent peers and random waits stay within two seconds. Repeated announcements can still displace a real peer.
7. `src/socket.rs`: PeerDrop #220 keeps IPv4 announcements on the local network with a hop limit of one.

Run the tests with `cargo test --lib --manifest-path vendor/swarm-discovery/Cargo.toml`, and delete the `Cargo.lock` that this writes. CI doesn't run them, since `vendor` is outside the workspace. PeerDrop (`Today20092/peerdrop`) carries the same copy: change both together.

Drop each patch once upstream has it; drop this copy once none is left. Patch 2 is written up for upstream in the description of the Waft PR that closes issue #421.
