# 0024: The core joins Transfers, the Outbox and History into one Activity

Status: accepted (2026-12-25)

## Context

The core publishes three lists that overlap: a queued send is in Transfers, the Outbox and History while it goes out. Each screen picked one place for a send by itself, and repaired the order the lists arrive in: History in `placeActivity`, Send in `OutboxTracker` and two effects, and four screens each left Standby copies out of the Outbox. `CODING_STANDARDS.md` calls a screen that repairs core state a bug, and one was real: History only looked at the Outbox when it drew, so a Send again that queued and was delivered between two draws said "Sent again" until the screen was opened anew (#800).

## Decision

- **One snapshot, `Activity`.** The core joins the three lists (`crates/waft-core/src/activity.rs`) and sends `CoreEvent::Activity` whole whenever the join changes; `Core::activity` reads it. The three lists stay: a row names records, and the screens show them from the lists.
- **One row for each recipient of each send**, and one for a receive (`Placed`). A send to several people can be in several places at once (Sam has it, Ana's waits in the Outbox), so a row for the whole send could not say where it is.
- **A row says its place**: running, waiting, asking, stuck, attention, completed. History shows the first two as In progress, the next three as Needs attention.
- **A row names what it is shown from**: `transfer` (the one running, or the last that ended), `outbox` (the entry it waits in), `standby` (the Standby copy beside its offer) and `history` (the row that counts for it). It copies none of them.
- **The key is `id` and `to`.** `id` is the id the core first gave for the send: its transfer, or its Outbox entry when every recipient was offline. That is the delivery id (ADR 0020) for a first attempt and for everything the Outbox does. A screen that started a send finds its row by the id it was handed, plus the recipient, or by the Outbox entry alone.
- **Not the delivery id in one case.** A Retry failed or Send again that runs directly is a new transfer, and `TransferStatus` doesn't say which delivery it is an attempt at. Its row has its own id until it ends; then History folds it into its send's row (ADR 0020), and the row is the send's again. The screen that started the attempt was handed its id, so it finds it. Putting the delivery id on `TransferStatus` would close this; nothing needs it yet.
- **The join is pure, and one thing is remembered.** `place` is a function of the three lists, the open name conflicts and the Outbox entries that left. The lists forget an entry once it leaves, and a screen following it must hear that it left, and which try was its last. `Activity` remembers that for the last 100 entries, as a row with the place `left`. It takes in every list the core publishes, in order, inside `EventBus::emit`, so nothing between two draws is missed.

## Consequences

- Screens look rows up and never compare lists. `src/lib/activity.ts` holds those lookups; it has no rule about order.
- A send that went through the Outbox and ended has two rows: its History row (attention or completed) and a `left` row for the screen that followed the entry. History ignores `left` rows.
- A row can name a record the screen hasn't been sent yet, or no longer has; the screen skips it until the next snapshot.
- Unit tests of the join feed lists to `place` and `Activity::see`. Screen tests state the rows, or use `src/lib/activity-fixture.ts`, which gives each list item the place it has by itself.
