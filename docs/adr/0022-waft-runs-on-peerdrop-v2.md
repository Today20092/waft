# 0022: Waft runs on PeerDrop v2, and keeps every feature

Status: accepted (2026-12-16). Supersedes ADR 0019, and ADR 0004 once `waft/control/1` is removed.

[ADR 0026](0026-peerdrop-first.md) supersedes the exception for LocalSend, Magic Wormhole and sendme below. Preserve the workflows while moving their implementations upstream.

## Context

ADR 0019 put PeerDrop beside Waft's own protocol, `waft/control/1`: other apps reached Waft through PeerDrop, and Waft devices talked to each other in their own protocol. PeerDrop has since moved to its own repository, and its version 2 is built and tested against a second program written from the specification alone (`Today20092/peerdrop`).

Two protocols mean two sets of rules to keep right, and an app that speaks PeerDrop only ever sees part of Waft. The goal of PeerDrop is a protocol anybody can use, with Waft as its first full app. Few people use Waft yet, so this is the cheapest time to change.

## Decision

1. **One protocol.** Waft talks to every peer, Waft or not, over PeerDrop v2 (`/peerdrop/2`) on iroh, using the `peerdrop` library from its own repository. Waft keeps answering PeerDrop v1. `waft/control/1` is removed at the end of the move.
2. **Every feature stays.** Nothing that Waft does today is dropped. Each feature moves to the level where it belongs:
   - **PeerDrop core**, when the v2 specification already has it: sends and fetches, accept and decline, progress, pause, cancel, resume and range repair, delivery checks, links, local discovery and capability tokens.
   - **An open PeerDrop extension (`x-…`)**, when another app could use it too: pairing (`x-pake-pair`, `x-short-code`), holders and sealed sends, text drops and drop-folder tags. Each one is written into PeerDrop's specification as an experiment ([PeerDrop's extension rules](https://github.com/Today20092/peerdrop/blob/main/docs/extensions.md)), so another app can implement it from the text.
   - **A Waft-only extension (`x-waft-…`)**, when only Waft devices can use it: My devices, contacts, rules and faces kept in step, the Waft profile, and the push ID that wakes a closed phone.
3. **Pairing is on in Waft.** PeerDrop keeps `x-pake-pair` off by default until an outside review. Waft turns it on: it is the same SPAKE2 exchange that Waft has shipped since ADR 0005, so the risk is the one Waft already takes.
4. **One branch.** The work lands on the `peerdrop-v2` branch. Each step is its own issue and its own PR into that branch. The branch merges into `main` once, when every step is done and the published PeerDrop v2 release is pinned. `main` keeps working on `waft/control/1` until then, and is merged into the branch as it moves.
5. **Existing installs keep their data.** Contacts, My devices, pairings, History, Drop folders and app tokens move over on first launch. An older Waft that meets a new one is told to update.

## Consequences

- Any app that speaks PeerDrop v2 sends to and receives from Waft as a full peer, and can add holders, pairing and the other open extensions from the specification.
- About a quarter of `waft-core` (`wire`, `control`, and the parts of `blobs` that only direct sends use) goes away. LocalSend, Magic Wormhole and `sendme` tickets stay as they are (ADR 0009).
- PeerDrop gains its first real app, and its phone tests (PeerDrop #26, #44) run on Waft.
- A Waft from before the merge can't talk to one after it. It sees a peer that asks it to update.
- Speed is unproven until PeerDrop #34 measures v2 on real networks. If v2 is slower than Waft's iroh-blobs sends, the merge waits.
- The plan, with one issue per step, is in [`docs/plans/peerdrop-v2.md`](../plans/peerdrop-v2.md).
