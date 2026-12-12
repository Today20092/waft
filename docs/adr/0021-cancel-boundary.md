# 0021: A cancel stops what isn't saved, and the saved files decide the result

Status: accepted (2026-12-12)

## Context

Either side can cancel at any time, and the press can race the end of the save. Before this, the side that pressed Cancel said "Cancelled" at once. Files could already be in the other person's folder, and the two devices could disagree about the same transfer (#587). A sender that closed too soon also made the receiver say the transfer failed (#526).

## Decision

- **The boundary is per item.** An item is saved once it has its final name at its destination. A cancel stops every item that isn't there yet. It never removes one that is.
- **Putting a file in place isn't interrupted.** A cancel that arrives while the last step of a file is running waits for it, and then counts that file as saved.
- **A finished save wins.** When every item is saved before the cancel takes effect, the result is delivered, on both sides, whoever pressed Cancel.
- **Some saved, some not** is a partial result: the saved items, plus the rest as cancelled (`ItemTally.cancelled`).
- **The receiver decides.** The sender tells it about the cancel, keeps the content available while it waits, and uses its answer. Until then both screens say "Cancellation requested" (`TransferStatus.cancelling`).
- **No answer** within 15 seconds, once the receiver had accepted, is `unconfirmed`, never "cancelled". Check delivery (ADR 0020) can settle it later. Before the sender has heard that they accepted, it is cancelled. One gap remains: if the acceptance itself was lost on the way, they may have saved something.

## Older versions and other protocols

- The reply's cancelled items are an optional field, so protocols 1 to 3 stay compatible. A receiver that predates this reads the sender's cancel only in its first 30 seconds and doesn't say what it saved. The sender waits 3 seconds for one like that, then closes the connection.
- LocalSend confirms each file, so a cancel keeps the confirmed ones as delivered. Wormhole confirms only the whole transfer. Once every byte is out on either of them, a cancel with no confirmation is `unconfirmed`.
- In a browser that saves into a folder the person picked, the page can't see which files stayed after a cancel, so it doesn't count them.

## Consequences

- Cancel can take a moment, and can end in "Delivered". The screens stay until the result is known.
- PeerDrop v1 doesn't define a cancel during the save yet (`docs/protocol/peerdrop-v1.md`, section 7). This is the rule to carry over (#597).
