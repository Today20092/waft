# Moving Waft onto PeerDrop v2

Waft stops using its own protocol, `waft/control/1`, and talks to every peer over PeerDrop v2, keeping every feature it has ([ADR 0022](../adr/0022-waft-runs-on-peerdrop-v2.md)). Tracking issue: #634.

## How the work lands

Each step is one issue and one PR into the `peerdrop-v2` branch. That branch merges into `main` once, when every step is closed. Merge `main` into the branch as it moves. The Bluetooth work (#572) is paused until this lands, and resumes on top of PeerDrop v2 (#649).

```mermaid
flowchart LR
  A["#639 PeerDrop v2 library"] --> B["#640 Phone tests"]
  A --> C["#641 One connection"]
  C --> D["#642 Pairing"]
  C --> E["#643 Sends"]
  E --> F["#644 Drop folders, request links"]
  D --> G["#645 Browser"]
  E --> G
  D --> H["#646 My devices"]
  E --> I["#647 Holders"]
  H --> I
  I --> J["#648 Push wake-up"]
  E --> K["#649 Offline links"]
  B & F & G & J & K --> L["#650 Move installs, remove old protocol"]
  L --> M["#651 Prove and ship"]
```

## Where each feature goes

| Feature today                                                            | On PeerDrop v2                                          | Step |
| ------------------------------------------------------------------------ | ------------------------------------------------------- | ---- |
| Talking to other PeerDrop apps                                           | Core v2, and v1 still answered                          | #639 |
| Profile, faces, Nearby, Discoverability                                  | Core `hello` and local discovery, plus `x-waft-profile` | #641 |
| Pairing from Nearby, code, link, QR; finding a moved device              | `x-pake-pair`, `x-short-code`, address lookup           | #642 |
| Files, folders, resume, cancel, Check delivery, retry, sends to a person | Core transfers, `bao_ranges`, `delivery`                | #643 |
| Text and links                                                           | `x-text`, open                                          | #643 |
| Drop folders                                                             | `x-drop-folder`, open                                   | #644 |
| Request links                                                            | Core capability tokens                                  | #644 |
| Receive, send and pair in a browser                                      | PeerDrop in `waft-web`                                  | #645 |
| My devices; contacts, rules and faces kept in step                       | `x-waft-…` messages                                     | #646 |
| Sealed sends, holders, `waft-holder`, receipts                           | `x-hold`, open                                          | #647 |
| Waking a closed phone                                                    | Push ID in `x-waft-profile` and `x-hold`                | #648 |
| Android hotspot, Peer link, offline iPhones                              | Transport under PeerDrop, unchanged                     | #649 |
| App access tokens                                                        | Core capability tokens                                  | #639 |
| LocalSend, Magic Wormhole, `sendme` tickets                              | Unchanged (ADR 0009)                                    | none |

Open extensions (`x-text`, `x-drop-folder`, `x-hold`) are written into PeerDrop's specification as experiments, so another app can build them from the text. `x-waft-…` extensions stay in Waft.

## Before the merge into `main`

- Every step issue above is closed.
- The published PeerDrop v2 release is pinned (PeerDrop #45).
- PeerDrop #34 shows v2 is not slower than today's sends, or the owner accepts the difference.
