# 0013: Holder hand-off

Status: accepted (2026-12-04)

## Context

Issue #128 lets a desktop hold a send while its recipient is off. ADR 0012 makes such a send sealed, so any device can keep and serve it. This decides how a send reaches a holder, how the holder delivers it, and how the sender learns the end, over `waft/control/1`, without breaking older peers.

## Decision

- **Who seals:** the sender's Outbox, for a queued send whose recipient is offline and announced `seals` in its profile (older peers never get a sealed send).
- **Choosing a holder**, in order (decision 6): a device in the recipient's shared My devices marked `holds`, the sender's own devices whose profile says `holds_mine`, then a Person contact whose profile says `holds_contacts`. One copy.
- **Hand-off:** `Request::Hold { root, for_device, size, sealed, addr }`. The holder refuses (`Refused`) unless it is a desktop and its *My devices* switch is on and the sender or recipient is in its group, or its *My contacts* switch is on and the sender is a Person contact; blocked devices and strangers never. It admits the send into `HeldStore` or answers `Failed` when full (the sender keeps it and says "Desktop is full, kept on this device instead"). Then it answers `Accepted`, **pulls** the ciphertext through the sender's guest list (iroh-blobs Push stays off), checks the size, keeps it under a `waft-held-…` tag and answers `Done`. The sender's entry becomes `OutboxState::Held`.
- **Delivery:** on presence for contacts, and every minute for others, the holder sends an `Offer` with `held: true`, the sealed header and no items. The recipient opens the header, takes the signer as the sender (it must be a non-blocked contact) and applies that contact's prompt and auto-accept rules, then fetches from the holder.
- **Endings:** delivered, declined, expired, dropped by the holder, or its device or contact removed, the holder deletes the copy and keeps a notice until the sender hears `Request::HeldEnded { root, for_device, outcome }`; the sender closes the entry and History gets a send row (Completed, or "Expired: not delivered" / "Not delivered: the holder removed it"). `Request::HoldCancel` lets the sender delete a held copy.
- **Compatibility:** every new field is optional and omitted when false; an older peer drops an unknown request and keeps the link (tested), and refuses a held offer because it has no items.

## Consequences

- A refused held offer counts as declined, also when the recipient was only busy.
- A cancel that can't reach the holder leaves the copy until it expires.
- The second copy and collecting on another device (decisions 7 and 8) are stage 4.
