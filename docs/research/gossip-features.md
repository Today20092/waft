# Possible features on iroh-gossip

Status: idea, not planned. Nothing here has been checked against Waft's current model (contacts, holders, own devices in `GLOSSARY.md`).

iroh-gossip broadcasts messages to everyone subscribed to a topic, and members can join and leave at any time ([Gossip](https://docs.iroh.computer/connecting/gossip.md)). Waft doesn't use it today: presence is one control connection per contact, which suits a small contact list ([iroh-features-and-premium.md](iroh-features-and-premium.md), feature table).

## Where it could fit

1. **Keeping your own devices in sync.** One private topic per person carries contacts, settings, names and photos (and history, if wanted) to all of that person's devices. A device that was offline catches up from whichever one is on. This is the strongest fit, because it's shared state, not a file transfer. Check first whether it overlaps with how holders and own devices work today.
2. **Rooms: sending to many people at once.** A teacher or presenter opens a room code, everyone joins, and one file offer reaches them all. Receivers fetch pieces from receivers who already have them (iroh-blobs can fetch from several providers), so the sender's upload isn't the bottleneck. A possible paid feature for teams or events ([iroh-features-and-premium.md](iroh-features-and-premium.md), section 2).
3. **Groups: "Family" or "Team" as one recipient.** Presence and offers go over one topic instead of one connection per contact. This only beats today's design once groups reach dozens of people.

## Before building

- Licence: iroh-gossip is MIT OR Apache-2.0, so ADR 0002 allows it (unverified for the current version; check `deny.toml` in CI).
- Version: the research note lists iroh-gossip 0.103.0; it has to match Waft's iroh version.
- Next step for any of these: a short design note, like [folder-sync-on-iroh.md](folder-sync-on-iroh.md), then a GitHub issue with the `planned` label if it goes ahead.
