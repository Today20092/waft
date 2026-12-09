# 0016: Push wake-up through api.usewaft.app

Status: accepted (2026-12-06). Supersedes the open questions in issue #81.

## Context

A phone only receives while Waft runs. On Android that meant a foreground service with a permanent "ready to receive" notification for anyone with a Contact. People want offers to reach a closed app without that notification. Only the operating system's push service can start a closed app, and on Android that is Firebase Cloud Messaging (FCM). Sending through FCM needs Waft's service-account key, so volunteers can't run the sender; it has to be Waft's own server (`docs/research/p2p-notifications.md`, option B).

## Decision

- **Push ID.** Each Android device with Google Play Services makes a random **push ID** and a secret **push key**. The push ID, not the FCM token, is what other devices learn. It travels only in the profile sent to Contacts (`Hello`, and pairing once the key is proven); a Nearby probe, an offer to a Nearby device, a link and a Wormhole code never carry it. Contacts paired before this change get it the next time they connect, because the field is optional in the profile (older peers ignore it).
- **Worker.** `api.usewaft.app` maps push ID to FCM token in D1 (`push` table, migration `0004_push.sql`):
  - `POST /push/register {id, key, token}` saves or refreshes the token. The first registration of an ID stores a hash of its key; later ones must show the same key, so a Contact who knows the ID can't move it to another phone.
  - `POST /push/unregister {id, key}` forgets the token but keeps the key hash until the row goes stale, so a former Contact can't claim the ID (Wake by push turned off; migration `0006_push_keep_owner.sql`).
  - `POST /push/wake {id}` sends one empty, high-priority FCM data message (its only field is a constant `wake`), at most once a minute per push ID (a conditional update in D1, so it holds across locations). Wakes share an Android `collapse_key`, so ones queued while the phone is offline arrive as one. Unknown IDs, unregistered IDs, and tokens FCM reports as gone (`UNREGISTERED`, `INVALID_ARGUMENT`, `SENDER_ID_MISMATCH`) get 404; only the token that failed is forgotten. A send that fails otherwise gets 502 and gives the minute back.
  - It stores no IP addresses and logs no tokens (ADR 0008). Rows nobody refreshed for 270 days, FCM's own staleness limit, are deleted by the daily cron.
- **Sender.** When the Outbox holds a queued entry for an offline Contact that gave a push ID, the core asks `Platform::wake` to wake it: once at once, then with the Outbox's backoff (1 minute doubling to an hour), and again at once after the Contact has been online. The desktop and Android shells post to `/push/wake`; the browser does not wake anyone yet. Delivery itself stays as before: the Contact connects, and the Outbox sends the offer. Since ADR 0013's addendum "Wake first, then hold", wakes also go on while a send is held, and the recipient's or sender's own holder wakes it too.
- **Receiver (Android).** A `FirebaseMessagingService` handles the wake. With Waft's process still alive it tells the core to redial its Contacts and keeps the background service up for two minutes, so the offer arrives and the normal offer notification shows. With no process (swiped away or killed), Android doesn't let a background app open its activity, and the core starts only with the activity, so it shows one generic notification ("Something is waiting for you in Waft"); a tap opens Waft, which connects and shows the offer.
- **Setting.** "Wake by push" (`Settings.wake_by_push`) is on by default, explained in one line on the first-run "Let Waft reach you" sheet, with a switch in Settings. Turning it off unregisters the ID and tells Contacts (the profile goes out again without it).
- **Background service.** With Wake by push on and Play Services present, the service runs only during transfers and wake windows, Nearby discovery included. Without Play Services, or with the setting off, it keeps today's always-on behaviour. UnifiedPush can come later as a second adapter if people ask.

## Consequences

- Google learns that some device got an empty signal at some time, and the Worker learns which push ID woke which token, never who sent or what. The privacy page says: "To wake Waft when a contact sends you something, Google delivers an empty signal. It contains no names or files." The Play data-safety form needs the same change.
- A force-stopped app (Settings → Force stop) gets no FCM messages until it is opened again; that is Android's rule.
- While closed, the phone is not visible in Nearby; Contacts still reach it.
- A Contact can wake a phone at most once a minute. A blocked or forgotten Contact keeps the push ID and can still wake it; accepted, because the signal is empty and rate-limited. Rotating the ID can come later if that is abused.
- iOS (APNs) stays with issue #30.
