# Does PeerDrop use fast connections?

17 December 2026 · Waft main at d4e71835 and the v2 migration at e978c683

**Yes, native PeerDrop already supports direct QUIC through iroh.** The open question is how often file bytes travel directly and how long a verified save takes on real devices. Keep automatic routing as the default while measuring that.

## What runs today

The [v1 specification](../protocol/peerdrop-v1.md) separates file messages from their transport. Section 4 defines iroh. It names Tailcat as a possible alternative. The [Waft migration](https://github.com/Today20092/waft/blob/e978c68357c9aa00fd8c7ffe9450c1d8a427d467/crates/waft-core/Cargo.toml) pins [PeerDrop v2](https://github.com/Today20092/peerdrop/blob/c40814b8af3a61f0b2ddadf0b82c877fee4e5e61/docs/protocol/peerdrop-v2.md). Section 2.2 puts two-way control streams and one-way file streams on one QUIC connection. Neither revision reviewed implements a Tailcat binding.

[iroh](https://docs.rs/iroh/latest/iroh/) can connect through a relay while trying to open a direct UDP path through routers. A small file can finish before that succeeds. The v2 route policy table permits both paths in `auto`. With `direct_only`, no file bytes may use a relay. The current implementation loses relay-assisted hole punching in that mode, so some sends fail. The [browser implementation](https://github.com/Today20092/peerdrop/blob/c40814b8af3a61f0b2ddadf0b82c877fee4e5e61/docs/benchmarks/browser-direct.md) requires a relay.

[Tailcat](https://tailscale.com/blog/tailcat) gives programs an encrypted pipe using WireGuard, NAT traversal and DERP relays without a Tailscale account. Its [native client](https://github.com/tailscale/tailcat) starts through DERP and tries to upgrade to direct UDP. Its browser demo also requires a relay. A PeerDrop binding would need to define peer identity, version selection and stream handling on both ends. A faster connection cannot be inferred from the choice of encryption or relay network.

## What to ask for, in priority order

1. **Direct path rate** is the share of transfers that reach the peer without an intermediary. Use [iroh] path changes to count both transfers and bytes sent directly.
2. **Verified completion time** runs from Send to the receipt confirming a checked save. Compare the [PeerDrop benchmark] across small files, folders and large files.
3. **Goodput** counts useful file bytes per second. Divide verified payload by elapsed time in the [Waft tests], excluding retries from the byte count.
4. **NAT traversal** helps devices behind routers reach each other. Compare [iroh] hole punching success on home Wi-Fi and cellular.
5. **Relay fallback** keeps a transfer possible when direct access fails. Test [iroh] with direct UDP blocked and record failures too.
6. **Time to first byte** measures startup. Record when the first payload arrives separately from the final receipt in the [PeerDrop benchmark].
7. **Connection reuse** carries another send over an existing connection. Compare cold and warm runs as in the [PeerDrop benchmark].
8. **QUIC flow control** limits outstanding data according to receiver capacity. Check for stalls with a slow disk before tuning [stream windows](https://www.rfc-editor.org/rfc/rfc9000.html#section-4).
9. **Transport binding** maps PeerDrop's messages and identities onto a connection. Require two interoperating implementations before advertising another option alongside [v1](../protocol/peerdrop-v1.md).

## How to decide

The [Waft tests] recorded 182.8 MiB/s for v2 versus 169.1 on main for a large Linux loopback send. Both endpoints ran on one machine. A Samsung round trip verified the contents but did not record the route. Neither test compares Tailcat with iroh.

Borrow path reporting from overlay networks such as [Tailcat](https://tailscale.com/blog/tailcat), where reaching a peer says little about saving a file. Borrow cold and warm trials from [connection benchmarking][PeerDrop benchmark], where a reused connection can hide setup costs. Include disk writes and verification in the user-facing result.

Run repeated trials on the same two devices over LAN, separate home networks, cellular and a restricted network. Record median and slowest 5% completion times, success rate, time until direct, CPU and disk use. Keep browser results separate. If relay use or setup dominates, prototype Tailcat under identical conditions with the same checks. If the delay is in file handling, fix that first.

[iroh]: https://docs.rs/iroh/latest/iroh/
[PeerDrop benchmark]: https://github.com/Today20092/peerdrop/blob/c40814b8af3a61f0b2ddadf0b82c877fee4e5e61/docs/benchmarks/ttfb.md
[Waft tests]: https://github.com/Today20092/waft/blob/e978c68357c9aa00fd8c7ffe9450c1d8a427d467/docs/testing/transfer-matrix.md
