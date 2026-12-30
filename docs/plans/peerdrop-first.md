# Moving transfer implementations upstream

[Waft #843](https://github.com/Today20092/waft/issues/843) tracks [ADR 0026](../adr/0026-peerdrop-first.md). This follows the [v2 integration](peerdrop-v2.md). The original release can ship while these migrations are open.

## Inventory and order

1. **Public interface.** Keep the current PeerDrop Carrier as the integration point. Use the application contract ([#176](https://github.com/Today20092/peerdrop/issues/176)), optional adapter interface ([#200](https://github.com/Today20092/peerdrop/issues/200)) and upgrade tests ([#201](https://github.com/Today20092/peerdrop/issues/201)). Treat drafts as design input until released.
2. **LocalSend and sendme.** [#172](https://github.com/Today20092/peerdrop/issues/172) covers discovery and transfers with LocalSend and collection tickets with sendme. Retire the LocalSend implementation and Carrier together. Split ticket handling from Link shares before retiring the iroh Carrier. Verify that a link remains usable in a browser and a discovered device appears once.
3. **Magic Wormhole: moved.** The mailbox, transit and folder format are PeerDrop's `peerdrop-wormhole` crate ([#203](https://github.com/Today20092/peerdrop/issues/203)). `carrier/wormhole.rs` stays as Waft's side of it: the code on the screen, the blob store, room and errors. What was run is in the [transfer matrix](../testing/transfer-matrix.md). To go back, revert the pull request that adopted it: nothing on disk changed its format.
4. **Shared plumbing.** Audit networking, discovery, pairing, stream recovery, blob storage and offline links with each move. Move reusable mechanics behind public interfaces. Keep platform radio access, local storage choices, app tokens and trusted-device policy here. Account for native, browser and phone paths before dropping an iroh or blob dependency.
5. **Extensions.** Review text and drop-folder messages for independent consumers. Keep profile and device sync under Waft’s namespace. For [holding](../protocol/x-hold.md), evaluate sealed hand-off, retrieval, cancellation and receipts in [#184](https://github.com/Today20092/peerdrop/issues/184). Keep device selection, limits and notifications here. A second app can justify proposing an upstream experiment. Stable promotion still needs measurements, independent interoperability, rejection cases, the complete contract and any required outside review.

## What PeerDrop 0.3.1 can replace

Checked against the public Rust API at `v0.3.0` on 2026-12-29, and for Magic Wormhole at 0.3.1 on 2026-12-30.

| Waft code                                           | What a release still has to offer                                                                                                                                                      |
| --------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| LocalSend, sendme tickets                           | A released adapter ([#172](https://github.com/Today20092/peerdrop/issues/172), [#200](https://github.com/Today20092/peerdrop/issues/200))                                              |
| Finding devices over mDNS, `vendor/swarm-discovery` | `Nearby` that can stop advertising (Discoverability), user data (`rev`) in each `Sighting`, and a choice of service name (`waft`)                                                      |
| Finding a pairing code (`find_slot`)                | The same: `Nearby::attach` has no way to stop, so a hidden device would keep listening after one code                                                                                  |
| Saving a folder (`carrier/peerdrop/folder.rs`)      | Nothing is missing in the API. `Folder` has to match Waft on 10,000 small files (`pnpm bench net`), on reusing files already in the folder, and on the Windows and macOS replace races |
| The endpoint and DHT lookup                         | `Node` that accepts another program's ALPNs and address lookups                                                                                                                        |

## Exit tests for every move

Record the SDK tag, peer versions, supported platforms and rollback in the tracking issue. Test a non-Waft peer both ways, including refusal, interruption, retry, cancellation, unsupported routes and a lost final response. Verify the saved files, consent, deduplication and History. Never turn a weaker acknowledgement into proof of a save. Check upgrades and rollback with pending sends.

Keep the existing path until the replacement passes. Remove duplicate code, unused dependencies and its CI exception together. Review the combined migration against ADR 0026 before closing #843.
