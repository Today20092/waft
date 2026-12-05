# 0014: A serving store and an inbox store

Status: accepted (2026-12-05)

## Context

A desktop that holds sends (ADR 0013) kept them in the one blob store under the app's data folder, on the system drive. People want held sends on a bigger drive (issue #178). Moving the whole store would also move files arriving for this device, so a receive saved to Downloads on another drive ends in a copy instead of a rename. A separate store for held sends only would need peers to fetch from a second store, which is a protocol change older versions can't follow.

## Decision

- The core opens two stores. The **serving store** holds everything peers fetch from this device: send imports, sealed sends, held sends. It lives in the chosen held-sends folder (`<folder>/waft-blobs`), or `<data>/blobs` by default. The **inbox store** (`<data>/inbox`) holds only what this device downloads for itself (iroh fetches, LocalSend and Wormhole receives, partial downloads) before it is moved out. It is never served, so peers still see one store and nothing on the wire changes.
- Each store has its own leases. With one store (memory, the browser, a missing folder) both lease maps are the same map, as before.
- `Settings.held_dir` names the folder. It changes only through `move_held_dir`: the core copies each held send into a store there (verified blob by blob), records the folder and the old store, and the shell restarts. The next start deletes the old store.
- A chosen folder that isn't there at start is never recreated. Holding pauses (no new holds, no offers, not advertised), the inbox store also serves sends, and the held records stay for when the drive is back.

## Consequences

- Upgrading keeps `<data>/blobs` as the serving store in place; a receive half-finished at the upgrade starts over.
- Received files still stage on the data drive; a received-files folder on another drive still ends in a copy.
- Moving to another folder while the old one is missing drops what was held there, and its senders hear "removed".
