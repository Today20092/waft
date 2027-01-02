# 0013: Holder hand-off

Status: accepted (2026-12-04)

## Context

Issue #128 lets a desktop hold a send while its recipient is off. ADR 0012 makes such a send sealed, so any device can keep and serve it. This decides how a send reaches a holder, how the holder delivers it, and how the sender learns the end, over `waft/control/1`, without breaking older peers.

## Decision

- **Who seals:** the sender's Outbox, for a queued send whose recipient is offline and announced `seals` in its profile (older peers never get a sealed send).
- **Choosing a holder**, in order (decision 6): a device in the recipient's shared My devices marked `holds`, the sender's own devices whose profile says `holds_mine`, then a Person contact whose profile says `holds_contacts`. One copy.
- **Hand-off:** `Request::Hold { root, for_device, size, sealed, addr }`. The holder refuses (`Refused`) unless it is a desktop and its _My devices_ switch is on and the sender or recipient is in its group, or its _My contacts_ switch is on and the sender is a Person contact; blocked devices and strangers never. It admits the send into `HeldStore` or answers `Failed` when full (the sender keeps it and says "Desktop is full, kept on this device instead"). Then it answers `Accepted`, **pulls** the ciphertext through the sender's guest list (iroh-blobs Push stays off), checks the size, keeps it under a `waft-held-…` tag and answers `Done`. The sender's entry becomes `OutboxState::Held`.
- **Delivery:** on presence for contacts, and every minute for others, the holder sends an `Offer` with `held: true`, the sealed header and no items. The recipient opens the header, takes the signer as the sender (it must be a non-blocked contact) and applies that contact's prompt and auto-accept rules, then fetches from the holder.
- **Endings:** delivered, declined, expired, dropped by the holder, or its device or contact removed, the holder deletes the copy and keeps a notice until the sender hears `Request::HeldEnded { root, for_device, outcome }`; the sender closes the entry and History gets a send row (Completed, or "Expired: not delivered" / "Not delivered: the holder removed it"). `Request::HoldCancel` lets the sender delete a held copy.
- **Compatibility:** every new field is optional and omitted when false; an older peer drops an unknown request and keeps the link (tested), and refuses a held offer because it has no items.

## Consequences

- A refused held offer counts as declined, also when the recipient was only busy. One that nobody answers in 10 minutes ends as "No answer yet": the holder doesn't ask again by itself (#773).
- A cancel that can't reach the holder is saved and told again (see "Cancelling a held send" below).
- The second copy and collecting on another device (decisions 7 and 8) are below.

## Addendum: copies and collecting elsewhere (2026-12-04)

- **Second copy (decision 7):** when the holder that takes a send is one of the sender's or recipient's own, the sender hands the same sealed send to the next own holder in the list (online, switch on, room left) with the same `Hold`; a full or refusing one is skipped without a note. A contact's desktop keeps the only copy. Each copy counts against its holder's own limit. Then the sender tells each holder of the other with `Request::HoldCopies { root, for_device, copies }`, accepted only from the send's own sender. The Outbox shows one entry, `OutboxState::Held { …, copies }`: "Held on A and B".
- **Fetching from either:** each holder offers on its own. The recipient fetches from whichever offers first; a stopped download keeps its partial blobs for a week (`sweep_partials`; not in the browser), so the other holder's offer of the same root resumes it. We use one provider per receive, not iroh-blobs' multi-provider downloader: the guest-list access model admits one invited peer per hash per holder, and sequential offers with resume needed no new code.
- **Once only:** the recipient remembers the roots of held sends it has (the last 500) and answers a repeat offer `Done` without asking, and an offer during the receive `Failed { "busy" }`, which the holder tries again later.
- **One outcome:** delivered or declined, the holder's notice queue also tells the other copy's holder (`HeldEnded` from a listed copy drops it without telling the sender), and the sender's entry closes. Expired or removed on one holder, the entry stays held on the other and closes when the last copy ends. Cancel asks every holder.
- **Collecting on another device (decision 8):** the sender seals the header to the target and every other device in the recipient's My devices (a contact's shared list, or my own group), and passes those devices as `Hold.also`. The holder offers the target first; when the target is off it offers another of them, with `Offer.for_device` naming the target. That device accepts the offer only when the target is in its own group, and always asks, also for a trusted sender: "A send for your phone is waiting. Take it here instead?" (`IncomingOffer.insteadOf`). Taken, delivery completes as usual; left, that device isn't asked again for this send.

Consequences:

- ~~The second copy is pulled from the sender during the same hand-off, not from the first holder later: a second own holder that comes online after the sender went offline gets no copy.~~ No longer so: see "A holder makes the second copy" below.
- If the other holder is off when the send is delivered, its copy goes when it hears the notice, or when it next offers and the recipient answers it has it. A different device that collected it doesn't count: the target could still be offered the second copy in that window.

## Addendum: a contact who shows online but can't be reached (2026-12-06)

A queued send also goes to a holder when its contact shows online but this device fails to connect to them two times in a row (#162). Example: a phone on a network or VPN that blocks both the direct path and the relay, while your desktop reaches the contact well.

- **What counts:** a delivery try that ends with a network error (could not connect, no answer, or the connection broke). A direct send whose contact went away before it answered (#173) counts as the first. Any other failure, such as busy, starts the count again. A declined or cancelled send leaves the Outbox, so a holder never sees it.
- **Same path as offline:** the same holder order, sealed send, hand-off, delivery and endings as above. With no willing holder the entry stays queued and backs off as before.
- **One copy:** once held, the holder owns delivery and this device stops trying directly. Cancel still sends `HoldCancel`.
- **Says why:** the entry's `note` reads "Couldn't reach Sara from this device, so Desktop is delivering it", and the Outbox row shows it in place of the usual "Held on …".

Consequences:

- The count lives in memory: after a restart it starts again, so the first tries go direct.
- A receiver that fails mid-send for its own reasons also reports a network error, so it counts too. A holder then retries the send, which costs a copy on the holder but loses nothing.

## Addendum: wake first, then hold (2026-12-07)

The Outbox used to wake an offline Contact (ADR 0016) and hand the send to a holder in the same pass. A phone that answered the wake a few seconds later still cost a full upload to the holder, and once the send was held nobody woke the recipient again: the sender wakes only `Queued` entries, and holders had no push path (#289). The order of goals: the send always arrives, then it arrives fast, then it costs little.

- **Wait for the wake:** with a push ID, the sender wakes the recipient and waits up to 45 s before the hand-off. If the recipient connects in that time, the send goes direct and no holder is asked.
- **No wait when it can't help:** with no push ID, or after a wake that didn't bring the recipient online within the 45 s since they were last online, the hand-off starts at once. That second case lives in memory.
- **Stay awake for it:** a queued send keeps the background service up (`Platform::keep_alive`, as a Transfer does) until it went direct, was held, or the first hand-off try failed. With no holder taking it, the service may stop; the next tries run when Waft next runs.
- **The sender keeps waking:** wakes go on while the entry is `Held` too, whenever Waft runs on the sender. The Worker's one wake a minute per push ID keeps two wakers from doubling the pushes.
- **The holder wakes too:** `Hold.push` carries the recipient's push ID, sent only to the recipient's or the sender's own holders, never a contact's desktop. The holder wakes only the target device: 1 minute after taking the send, doubling to an hour, and again after each failed offer. The push ID goes with the held copy. Older holders ignore the field, and the sender's wakes cover them.
- **The Outbox says what the sender knows:** "Waking Sara…", then "Sara's phone didn't wake (Waft may be closed)", then "Desktop keeps waking Sara's phone" once Desktop holds it; where it is held is said or drawn beside it. The holder sends no progress back.

Consequences:

- A send to a phone that can be woken reaches it up to 45 s later than a held send could have started; in return a holder only takes sends that need holding.
- An app that was swiped away or killed still gets only the generic notification (ADR 0016); the send waits until the recipient opens Waft or expires.
- An own desktop learns the push ID of a Contact of its owner. The push ID can only send an empty, rate-limited wake.

## Addendum: take sends right away (2026-12-07)

A phone that sends has to stay open until the send is delivered or held: up to 45 s while it wakes the recipient, and for as long as an online recipient takes to answer. Close Waft before then and the send waits on the phone. A user with a desktop that is always on would rather hand it over at once.

The aims, in order: fewer sends left undelivered because the sender closed Waft, then less time the phone has to stay open after Send.

- **A switch on the holder:** _Take sends right away_ shows under _My devices_ when that switch is on (`Settings.hold_right_away`). The desktop's profile then says `holds_now`. Phones get no new setting.
- **Offline recipient:** while one of the sender's own devices that says `holds_now` is online, a queued send skips the wake wait. The sender still wakes the recipient, and the holder keeps waking it as before.
- **Recipient online but not answering:** while a direct offer waits for its answer, and that holder is on the same network (`Route::Local`), the sender seals a copy and hands it over with `Hold.standby`. The holder keeps a standby copy unoffered while the sender is online. A yes or no to the direct offer, or a cancel, drops the copy (`HoldCancel`). If the direct offer ends any other way, the sender sends `HoldRelease` and the holder offers it from then on. If the sender goes offline (Waft closed), the holder offers it too. The Outbox entry for the copy names the offer it waits beside (`OutboxEntry.alongside`). After a restart that offer is gone, so the entry is released.
- **"Hand to <desktop>" on one send:** the Sending screen shows one button for the whole send, beside Cancel, while the send is waking a recipient, queued, or waiting for an answer, and one of the user's own holders is online. It is one send with one set of files, so the people it still waits for share the button, even though each gets their own sealed copy. Each Outbox entry, which is one person's send, has its own button. It calls `Core::hand_to_holder` once for each person, and makes the same copy or hand-off as the switch, on any network, because the user chose it. It goes to the user's own holders only, never a contact's desktop. It needs no pop-up: the hint above it says what happens ("You can close Waft. Desktop delivers to Omar and Sara when they're online.").
- **Direct still wins:** a recipient who comes online during a hand-off gets the send direct, and the copy is cancelled.
- **One prompt:** the sealed header now carries the plaintext root (`plain`). A recipient asked for a send directly answers a held offer of the same send, from the same signer, "busy" while that prompt is open, and "done" for ten minutes after the send arrived, in case the sender's cancel reaches the holder late. That memory is short and never saved, so a later re-send of the same files still arrives. Older senders leave `plain` out, so their held offers prompt as before.
- **What the rows say:** "Copying to Desktop… 40%", from `Reply::Progress` that the holder sends while it pulls (only to senders that set `Hold.progress`), then "Held on Desktop · you can close Waft".

Consequences:

- When the recipient answers the direct offer, the copy cost a second upload over the local network. The switch keeps that to the same network. The button may use mobile data, because the user chose it.
- The copy beside a direct offer reads and seals the files again, so the phone reads them twice.
- An older holder ignores `standby` and offers the copy at once. The recipient's "one prompt" rule keeps that to one prompt, but an older recipient still sees two.
- **Saved once (#682):** the holder and the sender can both reach the recipient the moment it is back. The recipient saves one of them at a time: a direct offer waits while a held copy of the same send is being saved, and is told `DeliveryConflict` if that copy arrived; a held copy offered during a direct save is told `Busy`, and the holder asks again later. On `DeliveryConflict` the sender asks once more, under the same delivery id, whether the recipient has it, before it offers under a new id.
- If the holder doesn't notice that the sender has gone offline, the standby copy waits until it does.

## Addendum: cancelling a held send (2026-12-08)

A cancel used to be tried for about 15 s. A holder that was away then (asleep, off the network) kept the copy and delivered it later, while the sender's Outbox showed it gone. A cancel during a held offer also told the recipient "done", so a tap on the prompt said "Already delivered".

- **Saved until confirmed:** each `HoldCancel` is saved (`outbox-cancels`, `PendingCancel`) and told again on every Outbox look (presence changes and the one-minute timer), also after a restart, until the holder answers. It is kept 31 days, past the longest keep time.
- **Quiet withdrawal:** the holder remembers what its sender cancelled; an offer still waiting for its answer ends without "done" (`Withdrawn::Cancelled`). The recipient's prompt and notification close, and it gets no row.
- **Stops a download under way:** a cancel while the recipient is downloading makes the holder send `Failed { "cancelled by the sender" }` on the offer's stream, and wait up to 3 s for the reply so the connection stays open. The recipient listens on that stream during the download and stops, as for a direct send's cancel: its row says Cancelled, with no notification. Before this, nothing listened, and the download usually finished, because only the tag was deleted and the data stayed until the next clean-up. An older recipient doesn't listen and still finishes it.
- **Not offered again:** a holder whose copy was cancelled or delivered during an offer doesn't move on to the recipient's other devices.
- **A row for the sender:** Cancel on an Outbox entry adds a Cancelled History row, so the send can be sent again. If the holder had delivered it before the cancel arrived, its `HeldEnded` turns that row into a delivered one.
- **The wake notification goes:** on Android, opening Waft clears the plain "Something is waiting for you", also when the send behind it was cancelled.

Consequences:

- A cancel still can't beat a delivery already under way (Two Generals): the row then says delivered.
- A recipient who never opens Waft keeps the plain notification. A push that clears it could also hide another sender's waiting send, and the Worker allows one wake a minute per push ID, so there is none.

## Addendum: custody of a held send (2026-12-09)

A send that enters the Outbox should never be lost without a word: it ends only when the recipient proves they have it, or when the sender cancels it, the recipient declines it, or it goes Stale (#321). Three gaps broke that. The last copy's expiry closed the entry as "Expired: not delivered". "Delivered" was the holder's word alone. A file moved or deleted before a retry failed silently.

- **Signed receipt:** a recipient signs `Receipt { by, sig }` with its device key over the held send's root and the device it was for (`waft/receipt/1`). It writes `Reply::Receipt` just before `Done`, to a holder that set `OfferMsg.receipt`. That includes a repeat offer it answers "done". The holder keeps the receipt in its notice and passes it on in `HeldEnded.receipt`.
- **Straight to the sender too:** the recipient also queues `HeldEnded { outcome: Delivered, receipt }` to the sender in its own notice queue, which the holding loop sends whenever the sender is reachable. It does this only for senders whose profile says `receipts`. Receipts are idempotent: the sender settles on the first one that checks out, and answers `Done` to later ones without changing anything.
- **Only a receipt closes it:** the sender closes a held entry as delivered only on a receipt signed by the device it was for, or by another device of the recipient that may collect it (decision 8). From a holder, "delivered" with no receipt, or with a bad one, counts only as "my copy is gone": the entry stays open. The exception is a recipient whose profile lacks `receipts` (an older version). Then the holder's word still closes the entry, and History marks the row `unverified` ("Delivered, the holder says").
- **The last copy goes back to the queue:** a copy that expires, or that its holder drops or removes, leaves the entry. When it was the last copy, the entry goes back to `Queued` with a note ("The held copy expired, so it waits here again"). Its week's wait starts again, so it is held again or sent direct. It no longer closes as "Expired: not delivered" or "Not delivered: the holder removed it". Those outcomes stay only for older History rows.
- **Missing files say so:** the Outbox keeps source paths, not copies. When a queued entry's files can't be read again because one was moved or deleted, the entry goes Stale with the note "The file was moved or deleted, so this can't be sent again", and isn't tried until the user keeps it.
- **Compatibility:** `Profile.receipts`, `OfferMsg.receipt` and `HeldEnded.receipt` are optional and left out when unset. `Reply::Receipt` goes only to a holder that asked for it.

Consequences:

- An older holder doesn't ask for a receipt, so its "delivered" from a newer recipient doesn't close the entry; the recipient's own receipt does. If the entry went back to the queue first and the sender reaches the recipient before that receipt, the recipient gets the send twice. A second copy beats a lost send.
- A holder that lies about delivery costs a second copy, never a lost send.
- A recipient keeps a receipt for a sender that never comes back, as a holder keeps a notice.

## Addendum: a holder makes the second copy (2026-12-09)

The second copy (decision 7) was pulled only from the sender during the hand-off, so a send ended up on one holder whenever the sender went offline before a second own holder came online (#322). This is the "spray" half of spray-and-wait for a known small group: the copy count stays at 2.

- **Who copies:** a holder that keeps the only copy of a send for its own group (`HeldFor::MyDevices`, no other holder listed, not standby) hands it to one of its own My devices that holds and is online, with the same `Hold`. It waits one holding tick after the send arrives, so it doesn't race the sender's own second copy. A full or refusing holder is skipped without a note, until the send ends. A contact's desktop never copies.
- **Who takes it:** a `Hold` whose sealed header names another sender is taken only from a member of this device's group, and only when it would hold that send for My devices; a contact's desktop refuses it. The new holder records the header's signer as the sender, so the sender's cancel and notices work as for its own hand-off, lists the copying holder as the other copy before it pulls, so a copy is never copied on, and pulls the ciphertext from that holder through its guest list.
- **Both know:** each holder lists the other from the hand-off itself, without `HoldCopies` between them.
- **The sender learns:** the copying holder keeps a note (`held_copy_notices`) and sends the sender `HoldCopies { copies: [B] }` on its next contact; the sender adds B to the entry ("Held on A and B"). Any answer clears the note, since an older sender can't take it. The holder holds back its own end notice for that send until the sender has heard of the copy, so an end there moves the entry to B instead of closing it.
- **One outcome:** a `HeldEnded` from a holder the sender doesn't list yet is answered "not held here yet" and told again. When B's delivered or declined notice drops A's copy before the sender heard of B, A tells the sender that end itself. A cancel on A tells B (`HeldEnded` with `Removed` from a listed copy), so B's copy goes and its open offer ends without "done", also when the sender never heard of B.

Consequences:

- A copy costs one more upload, from the first holder, and room on the second, for every send to a group with two holders online at different times.
- A holder that comes online before the copying holder's next tick waits up to a minute for its copy.

## Addendum: turning holding on from another of my devices (2026-12-11)

Someone who mostly sends from their phone never sees their desktop's holding switch, so their sends wait on the phone although the desktop could keep them (#571).

- **`Request::TurnOnHolding`**, from one of My devices to a desktop: it turns on _My devices_ holding there, as its own switch would. Holding for contacts, _Take sends right away_ and the storage limit stay as they are. Answered with `Done`, `Refused` (the sender isn't in the group) or `Failed` with the reason (it can't hold now).
- **The tap on the other device is the consent.** The desktop doesn't ask. It remembers which device did it (`Settings.hold_turned_on_by`) and shows the name beside its holding state, until the switch is changed there.
- **Who can be asked:** a desktop that could hold says `can_hold` in its profile, holding or not. Older versions say nothing, so they are never offered.
- **Only online.** The request is never queued: the phone offers it while the desktop is connected and none of My devices holds. It then hands over the waiting sends with the existing `Core::hand_to_holder`, and later sends follow the existing rules.

Consequences:

- Any device in the group can make a desktop of the group use disk space, up to its storage limit. That is the trust My devices already have: they share contacts and blocks (ADR 0017).

## Addendum: late receipts and quiet retries (2026-12-12)

A receipt could arrive after the copy it proves had left the entry, and was lost: the send, back in the queue, went out a second time, or a cancelled row stayed cancelled (#591).

- **A late receipt still counts:** an entry remembers the roots of held copies that ended without proof (`OutboxEntry.past_roots`, saved). The recipient's receipt for one closes the entry as delivered while it is queued, stale or held again; a copy held since is cancelled. While a hand-off or delivery runs, the receipt is told again until that ends. This replaces "the recipient gets the send twice" above for a receipt that arrives before the next delivery.
- **After a cancel too:** the recipient's own receipt turns the cancelled row into a delivered one, without waiting for the holder's word, and is announced once. Saved cancels remember the roots for 31 days.
- **Quiet retries:** a queued send's try that fails for any reason leaves no History row and no notification while the entry stays in the Outbox.
- **What the rows say:** a held send names who has it and says you can close Waft; a queued one, or one still being copied, says it goes only while Waft runs here.

## Addendum on remembering answers across copies (2026-12-21)

A busy recipient could save 500 more sends before a second holder came back. A second device could also miss the first device's answer (#703).

- The recipient now keeps an answer for the lifetime of the copies, with the allowances for older holders and clock differences in [x-hold](../protocol/x-hold.md). This replaces the last-500 rule. New holders pass on the original deadline.
- My devices shares fingerprints of saves and declines (ADR 0017). A save identifies the delivery, a decline identifies the attempt, and a send addressed to individual devices includes the target in each key. Only the device that received the file can sign for it.
- A first send to a contact goes out before its files are read, so it carries no `plain` (#758). The recipient, and their other devices, then know a held copy of it by its delivery alone. A send that goes on after a pause reads the files first and names `plain`, as a holder may have delivered its copy meanwhile.
- An answer can arrive while another device is asking. It closes that question. If the devices cannot reach each other, they can still ask independently until they sync.

## Addendum: holders that vanish, unheard answers and a fair share (2026-12-24)

An audit found three ways a send or a holder could get stuck (#726).

- **A holder that never answers again:** a holder that was wiped or reinstalled can't say how a send ended, so the send said "Held" for ever. The sender now takes it back into its queue 31 days after the holder took it, when no holder can still have a copy. A receipt that comes later still counts.
- **A holder you remove:** forgetting or blocking a holder, or taking it out of My devices, ends its copies at once. It is told to drop them, and a send nobody else holds goes back into the queue.
- **A hand-off whose answer got lost:** the holder may have the copy although the sender never heard "done". The sender now saves who it handed which copy to before it asks (`OutboxEntry.maybe_held`), so a cancel reaches that copy too. Only a clear refusal forgets it.
- **A fair share:** the sends of one contact, all their devices together, take at most half of a holder's room and half of the sends it may keep. A send over that is refused as "full", which every version understands. The owner's own devices have no such limit.

Not changed: a decline still counts on the holder's word alone. A holder that lies can end a send as declined.

Consequences:

- One contact can't hand over a send larger than half the room. It waits on their device instead.
- A person who removes a holder may send a file twice when the holder had just delivered it. The recipient keeps one.

## Addendum: volunteers hold for strangers (2026-12-30)

A headless holder can also hold for people its owner doesn't know (#298), so a send gets through when neither side has a holder. It is off by default, and only `waft-holder` can turn it on.

- **Who is a stranger:** anyone who is neither one of the owner's devices nor a contact the holder holds for. While volunteer mode is on, that includes an unknown sender whose send is for one of the owner's devices, unless another of the owner's devices hands it over. Such a send used the room for trusted sends, which new identities could fill. With volunteer mode off, that rule is as before.
- **Two budgets:** strangers' sends (`HeldFor::Strangers`) and trusted ones never count against each other, and their undelivered notices are capped apart. On a shared disk a stranger's send is also refused when it would use space that trusted sends may still need. If a stranger holds a record under the id of a trusted send, the stranger's goes.
- **Charged first:** place, data and the sender's share are taken in full and saved before the first byte, and what didn't arrive is given back when the transfer ends. So senders at the same time can't pass a limit together. After a crash the full charge stays until the day or month is over.
- **What the limits are worth:** identities cost nothing, so limits for one sender are a courtesy. The total space and the data cap are the protection. By default the cap stops only new sends, so repeated deliveries can pass it; `volunteer_cap_pauses_deliveries` makes it hold for both.
- **Speed:** Waft delays each piece it stores or reads, and QUIC's flow control slows the peer. iroh needs no support for it.
- **No second copy, no push:** a volunteer keeps the only copy, and a stranger can't make it wake or tell other devices, apart from dialling the recipient's devices named in the hand-off.

Consequences:

- An older `waft-holder` can't read a list with strangers' sends in it: going back needs the backup made before the upgrade.
- A volunteer full of sends for devices that never come back stays full until they expire. A shorter keep time is the remedy.
