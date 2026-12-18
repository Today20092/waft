# 0020: A delivery keeps its id across attempts, and a sender can ask how it ended

Status: accepted (2026-12-12)

## Context

A receiver saves the files and then replies. If the connection drops between the two, the sender only knows that the bytes went (`unconfirmed`, #584). Sending again was the only way to find out, and it asked the person again and could save a second copy (#589).

## Decision

- **Two ids.** A transfer id names one attempt. The **delivery id** names what the attempts are for: it is the id of the first attempt, or of the Outbox entry, and every retry the Outbox makes carries it (`OfferMsg.delivery`). A send cut off midway goes to the Outbox as the same delivery. Send again to people who missed it is the same delivery too; to anyone who has it, it is a new one (#590).
- **What identifies a delivery** is the sender's key, the delivery id and the content root together. The key comes from the connection, so nobody can ask about another sender's delivery, and a reused id with other content never matches.
- **Order on the receiver: save, keep the end, reply.** A crash before the end is kept leaves the delivery unknown. Unknown is an answer, never a failure.
- **What is kept.** Only how it ended, per item when they differ: no file names or paths. Up to 500 deliveries for 30 days, the oldest dropped first. An end naming more than 1000 items isn't kept.
- **A repeat is answered, not saved.** An attempt at a delivery that already arrived hears the kept end: nothing is asked or saved again. Two attempts at once take turns. A delivery that ended declined or failed is offered as normal. A late failure never replaces an arrival.
- **Check delivery** is a read: `Request::Delivery { id, root }`. The answer is the kept reply, or `Unrecorded { saving }`. The sender asks only about a recipient whose result is `unconfirmed`, and only the device it sent to. It also asks by itself: just after such an end, and when that contact comes online (#590). Checking never sends anything.
- **Older versions.** Both are part of protocol 3. A protocol 2 device ignores the id and can't answer, so the sender says so and warns that sending again may make a second copy. LocalSend, Wormhole and link sends can't be checked.
- **What the Outbox tries again** (#590). A lost connection: yes, after a growing wait and at once when the contact comes back, one attempt at a time. A no, a cancel or a file that is gone: never. A device that couldn't save it (no room, a folder it can't write) answers `not saved`, and the send waits until the person chooses Keep trying.
- **Unsure which device has it.** When every byte went but no answer came, the Outbox tries only that same device until it answers: no other device of the person is offered it, and no holder gets a copy.

## Consequences

- The screens offer Check delivery before Send again. Send again appears once the check couldn't settle it.
- **Retry failed** (#593) is another attempt under the same delivery id, for only the recipients it certainly failed for, and for only their failed items where their device named them. The core decides who (`Retries::to` in `transfer/retry`), so Send, History and notifications agree. It claims each recipient in the send's History row, so there is one attempt at a time, and folds the end into that row. The wire doesn't change: an attempt at some of the items is an ordinary offer whose root is those items' own, so older apps need nothing new. Where only everything can go again, the screens say that a second copy is possible before a fresh send.
- A receiver that was reinstalled, or that dropped an old record, says it has no record. It can't tell "never arrived" from "forgotten", so the text doesn't either.
- The kept end says what was saved at the time. It doesn't say that the files are still there or that anyone opened them.
- PeerDrop (ADR 0019) carries this contract over in [its spec](https://github.com/Today20092/peerdrop/blob/main/docs/protocol/peerdrop-v1.md), section 3.7. It has no content root, so it matches a delivery by its items instead.
