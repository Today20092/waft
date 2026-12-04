# Notifications in peer-to-peer apps (Keet, Pears, and what Waft could copy)

Question: how do Holepunch apps (Keet, the Pear runtime, Bare, bare-kit, Hyperswarm, HyperDHT) show notifications on phones when the app is closed or in the background? Do they really work without a notification server, or does Keet use Apple Push Notification service (APNs) or Firebase Cloud Messaging (FCM) behind the scenes? And what should Waft do?

Checked 2026-12-04 against Holepunch's GitHub repos, docs.pears.com, keet.io, support.keet.io, the App Store and Google Play. GitHub links are pinned to the commit read that day.

**Short answer:** yes, Keet mobile uses FCM, and through FCM, APNs. Holepunch's own open source code says so: a "blind push gateway" receives a request over HyperDHT and sends it on through Firebase Cloud Messaging, and its defaults are Keet's title and Keet's iOS bundle ID. No server sees message text: an always-on "blind peer" builds an encrypted proof of the newest room data and passes it to the gateway, and the phone decrypts it in a notification extension. So "no servers" holds for message content, but not for waking a phone. Waking a closed app needs a server, run by Holepunch, Google and Apple. Keet's privacy statement and store listings don't mention this.

**For Waft:** keep the Android foreground service. When an iOS build exists, copy the Keet/Signal shape: a small push relay on Cloudflare that the sender calls, which sends an APNs alert with no file data and an encrypted sender name, which a Notification Service Extension decrypts. Until then, the Outbox retrying when the receiver opens the app is enough.

## 1. What Keet actually does

### Confirmed by Holepunch's code and docs

| Claim | Source |
|---|---|
| Holepunch has three push repos, all Apache-2.0: `blind-push` (created 2026-03-20), `blind-push-gateway` (2026-03-18), `blind-push-gateway-cli` (2026-07-28) | `gh repo view holepunchto/<name>`; [blind-push](https://github.com/holepunchto/blind-push), [blind-push-gateway](https://github.com/holepunchto/blind-push-gateway), [blind-push-gateway-cli](https://github.com/holepunchto/blind-push-gateway-cli) |
| The delivery path is "sender core -> blind-peering -> blind-peer -> push forwarder -> FCM -> receiver core" | [blind-push README.md:3](https://github.com/holepunchto/blind-push/blob/1a961006f1b6bf55926b914b05ce3ea26d1b497c/README.md#L3), diagram at lines 11–26 |
| The sender doesn't build the push. It asks a blind peer to; the blind peer builds an encrypted payload "from its replicated Hypercore state" and sends a `forward-push` request to the push forwarder | [blind-push README.md:7](https://github.com/holepunchto/blind-push/blob/1a961006f1b6bf55926b914b05ce3ea26d1b497c/README.md#L7) |
| The payload is encrypted with the room key (default `core.key`) and carries a Hypercore proof, sometimes with the newest block inline. If too big for "common push payload limits", it carries only a proof and the phone fetches the block over replication | [blind-push README.md:28, 32–45](https://github.com/holepunchto/blind-push/blob/1a961006f1b6bf55926b914b05ce3ea26d1b497c/README.md#L28) |
| The gateway "listens on HyperDHT, accepts `forward-push` RPC requests, and forwards them through Firebase Cloud Messaging". Config needs a Firebase service account file | [blind-push-gateway-cli README.md:3, 23, 42](https://github.com/holepunchto/blind-push-gateway-cli/blob/8d0d4ce9149f6738d144f41c32dd2fcf06b56672/README.md#L3) |
| It sends with `firebase-admin`'s `getMessaging(app).send(message)` | [blind-push-gateway-cli lib/fcm.js:2–3, 39–41](https://github.com/holepunchto/blind-push-gateway-cli/blob/8d0d4ce9149f6738d144f41c32dd2fcf06b56672/lib/fcm.js#L2) |
| Defaults are `title: 'Keet'`, `body: '✉️'` and APNs topic `io.keet.app` | [blind-push-gateway index.js:8–13](https://github.com/holepunchto/blind-push-gateway/blob/b86f8d0d899f32db0c6d2f9226cc2e4dd8ec7c4f/index.js#L8) |
| `io.keet.app` is the bundle ID of "Keet - Private Encrypted Chat" by Holepunch Inc on the App Store (id 6443880549, version 4.27.1), and the package name on Google Play | iTunes Search API (`itunes.apple.com/search?term=keet`); [Play listing](https://play.google.com/store/apps/details?id=io.keet.app) |
| Each message goes to an FCM **topic** named after the room's discovery key (hex). Android gets a `priority: 'high'` data message; iOS gets an APNs `alert` push with `mutableContent: true`, category `room_message`, and the encrypted payload | [blind-push-gateway index.js:104–142](https://github.com/holepunchto/blind-push-gateway/blob/b86f8d0d899f32db0c6d2f9226cc2e4dd8ec7c4f/index.js#L104) |
| A blind peer configured with `pushGatewayKeys` builds the notification with `blindPush.createNotification` and calls `forward-push` on a pool of gateways. Without gateways it does nothing | [blind-peer index.js:1053–1119](https://github.com/holepunchto/blind-peer/blob/097367591bd863ae1b95de863eadd2121e29cbcd/index.js#L1053); options at [docs.pears.com blind-peer reference](https://docs.pears.com/p2p/reference/helpers/blind-peer.md) (`pushGatewayKeys`) |
| Gateways "occasionally hit regional rate limits", so blind peers fail over to another gateway; since v3.18.1 they retry on FCM's `messaging/message-rate-exceeded` | [blind-peer index.js:427–431](https://github.com/holepunchto/blind-peer/blob/097367591bd863ae1b95de863eadd2121e29cbcd/index.js#L427); [blind-peer reference](https://docs.pears.com/p2p/reference/helpers/blind-peer.md) |
| The app side calls `blindPeering.sendNotification(core, …)`: "Ask the closest blind peer to create a `blind-push` notification for `core` and forward it to its configured push gateway" | [blind-peering README.md:48–60](https://github.com/holepunchto/blind-peering/blob/b5f188e5518e3ecc800a1e81362323523d7a4ad2/README.md#L48) |
| The Pear docs describe blind-peering as a client that keeps cores available "and to forward push notifications" | [docs.pears.com/llms.txt](https://docs.pears.com/llms.txt), entry for [blind-peering](https://docs.pears.com/p2p/reference/helpers/blind-peering.md) |
| On the phone, Bare's iOS sample registers for remote notifications and runs a `UNNotificationServiceExtension` that starts a small Bare worklet (8 MB memory limit), hands it the push `userInfo`, and replaces the title and body with what the worklet returns | [bare-ios app/App.swift:32–46](https://github.com/holepunchto/bare-ios/blob/d956fbf6e290b927f7a58239c78ca2cd0c557d07/app/App.swift#L32), [app/NotificationService.swift:4–33](https://github.com/holepunchto/bare-ios/blob/d956fbf6e290b927f7a58239c78ca2cd0c557d07/app/NotificationService.swift#L4) |
| Bare's Android sample declares a `com.google.firebase.MESSAGING_EVENT` service | [bare-android app/src/main/AndroidManifest.xml:10–14](https://github.com/holepunchto/bare-android/blob/f6cc7f3a7d0519a5986c2bf8b7bb2262c2aa6d6e/app/src/main/AndroidManifest.xml#L10) |
| `expo-bare-kit` packages this: iOS notifications add a Notification Service Extension target; Android notifications **require** `google-services.json` from Firebase. A "push worker" runs in its own worklet per notification and returns `title` and `body`; if it is too slow, iOS shows the push as received and Android drops it | [expo-bare-kit README.md:159–230](https://github.com/holepunchto/expo-bare-kit/blob/e238d91be5ba9551023315027e31b68f2d478aed/README.md#L159) |
| Keet's help centre talks about "push notifications your phone shows", and the "Message preview" setting keeps message content out of them | [support.keet.io: Notifications](https://support.keet.io/file-sharing-and-messages/notifications) |
| Keet's help centre explains blind peers (always-on peers holding encrypted room copies) but does not mention push | [support.keet.io: Blind Peering](https://support.keet.io/security-and-privacy/blind-peering) |

### What Keet's own policies say

- [Keet Application Privacy Statement](https://keet.io/application-privacy) (last updated 11 February 2025) names no push provider, no Google and no Apple. It predates the push repos above.
- App Store "App Privacy": "Data Not Collected" ([listing](https://apps.apple.com/us/app/id6443880549)).
- Google Play data safety: "doesn't collect or share any user data" ([data safety](https://play.google.com/store/apps/datasafety?id=io.keet.app)).
- keet.io says "No Servers or Third parties" ([keet.io](https://keet.io/)).

### Inferred, not confirmed

- **That the shipped Keet app uses this exact path.** The Keet mobile app is closed source. The evidence is strong: Keet's name and bundle ID as defaults, FCM rate limits hit in production, and Keet's help centre describing push settings. But I did not inspect the app binary, so I can't prove every Keet build uses it.
- **iOS also goes through Google.** The gateway only has an FCM sender, and builds an `apns` block inside the FCM message (index.js:124–139). So iOS pushes travel Holepunch gateway → FCM → APNs, and Google sees them as well as Apple.
- **Phones subscribe to FCM topics named after room discovery keys.** The gateway sends to `topic`, not to a device token, so the receiving app must subscribe to those topics. The subscribing code is not public (`gh search code subscribeToTopic --owner holepunchto` finds nothing). If so, Google can see which devices share a room (the same discovery-key topic), when messages arrive in it, and how many rooms a device is in. The gateway never needs device tokens.
- **Who runs the gateways and blind peers for Keet.** Not stated anywhere I found. Holepunch presumably runs them, since it holds the Firebase credentials for `io.keet.app`.
- **Desktop and Pear apps** don't need push: they stay connected while running. `pear-wakeups` is about link clicks, not push ([README](https://github.com/holepunchto/pear-wakeups)).

### What the "no servers" claim covers

Message content and room data do stay end to end encrypted, and the blind peer and gateway can't read them ([blind peering](https://support.keet.io/security-and-privacy/blind-peering); payload encrypted with the room key, blind-push README.md:40). But a closed phone app can only be woken by Apple or Google. Keet adds two always-on services (blind peers and push gateways) and both platform push services. Hyperswarm and HyperDHT themselves have no push mechanism; push is built on top of them.

## 2. What the phone platforms allow without push

**iOS**

- A Notification Service Extension runs only for a visible alert push with `mutable-content: 1`, can't change silent pushes, and gets "no more than 30 seconds" ([UNNotificationServiceExtension](https://developer.apple.com/documentation/usernotifications/unnotificationserviceextension), [didReceive(_:withContentHandler:)](https://developer.apple.com/documentation/usernotifications/unnotificationserviceextension/didreceive(_:withcontenthandler:))). It can decrypt and rewrite the text (as Keet does), but it is the wrong place to receive a file.
- Silent background pushes are "low priority", not guaranteed, throttled, and Apple says not to send "more than two or three per hour"; the app gets 30 seconds ([Pushing background updates](https://developer.apple.com/documentation/usernotifications/pushing-background-updates-to-your-app)).
- PushKit VoIP pushes must be reported to CallKit as a call; if not, "the system will terminate your app", and repeated failures stop VoIP delivery ([pushRegistry(_:didReceiveIncomingPushWith:for:completion:)](https://developer.apple.com/documentation/pushkit/pkpushregistrydelegate/pushregistry(_:didreceiveincomingpushwith:for:completion:))). Not usable for file offers.
- SimpleX puts it plainly: "iOS does not allow apps to run a background service" ([SimpleX notifications guide](https://simplex.chat/docs/guide/notifications.html)).

**Android**

- A foreground service can keep a P2P app reachable without any push, which is what Waft's `PresenceService` does (`connectedDevice|dataSync`, [AndroidManifest.xml:67–70](../../src-tauri/gen/android/app/src/main/AndroidManifest.xml)).
- `dataSync` services get 6 hours per 24 hours on Android 15+, shared by all the app's `dataSync` services ([FGS timeout](https://developer.android.com/develop/background-work/services/fgs/timeout)). `PresenceService.kt` already handles `onTimeout` (lines 23, 72).
- FCM high-priority messages can wake the device, but "should result in user-facing notifications"; otherwise FCM may deprioritise them ([FCM message priority](https://firebase.google.com/docs/cloud-messaging/android/message-priority)).

## 3. How other private apps do it

| App | Approach | Source |
|---|---|---|
| Signal | Server sends an FCM data message with the key `newMessageAlert` and no message content; the app wakes and fetches | [Signal-Server FcmSender.java:88–118](https://github.com/signalapp/Signal-Server/blob/413b1506d08f0357e0e71c90caf5775dcb554914/service/src/main/java/org/whispersystems/textsecuregcm/push/FcmSender.java#L88) |
| Session | User picks "slow mode" (background polling) or "fast mode" (FCM/APNs through a push server run by the Session Technology Foundation, registered over onion requests). FAQ lists what Google, Apple and STF learn | [Session FAQ](https://getsession.org/faq) |
| SimpleX Chat | iOS: Instant (token and encrypted notifications sent to the SimpleX push server, then APNs), Periodic (every 20 min, token only), or No push server. Android: no push server; a background service or periodic checks | [SimpleX notifications guide](https://simplex.chat/docs/guide/notifications.html) |
| Briar | No push at all; "If your contact is offline, your message will be delivered next time you're both online." Android only | [Briar manual](https://briarproject.org/manual/) |
| Matrix | Homeserver calls a separate Push Gateway, which "submits a push notification to the push notification provider (e.g. APNS, GCM)" | [Push Gateway API](https://spec.matrix.org/latest/push-gateway-api/) |
| UnifiedPush | Android: the user picks a push "distributor" (ntfy, Sunup, Conversations, NextPush, or an FCM-based one) instead of Google | [unifiedpush.org](https://unifiedpush.org/) |

The pattern is the same everywhere: either keep a process running (Android only), or use a small server that knows as little as possible and triggers APNs/FCM with an encrypted or empty payload.

## 4. What Waft could copy

Waft's case is easier than Keet's. A file transfer needs both devices online at the same time anyway, so the push only has to say "someone wants to send you files; open Waft". The Outbox already retries until the receiver is reachable. Waft needs no blind peer storing data.

| Option | How it works | Privacy | Cost | Complexity |
|---|---|---|---|---|
| **A. Keep the foreground service (Android), no push (iOS)** | As today on Android. On iOS, the receiver sees the file when they next open Waft; the sender's Outbox retries | Best: no third party | None | None |
| **B. Blind push relay on Cloudflare (Keet/Signal shape)** | Receiver registers its APNs (or FCM) token with a Worker under a random push ID and shares the push ID with contacts during pairing. When a send can't connect, the sender's core calls the Worker with the push ID; the Worker sends an alert push with `mutable-content` and a payload encrypted with a key the receiver shared at pairing (sender name, file count). A Notification Service Extension decrypts and shows it; tapping opens Waft and the Outbox delivers | Apple/Google see that a push arrived and when. The Worker sees push ID ↔ token and the sender's IP and timing, but no names or file data. Rate-limit per push ID so it can't be used to spam | Apple Developer Program, 99 USD a year (needed for any iOS app anyway, [Apple](https://developer.apple.com/programs/enroll/)); FCM is free ([Firebase pricing](https://firebase.google.com/pricing)); Worker within the free tier at Waft's scale (not measured) | Medium: Worker + APNs key, NSE target, token handling, a new `Core` method and seam per platform |
| **C. Holepunch's gateway as-is** | Run `blind-push-gateway-cli` (Apache-2.0, so code can be read or reused with credit) | Like B, plus Google sees iOS traffic, plus FCM topics expose who shares a "room" | Node service on HyperDHT, not iroh | High: wrong network stack; only worth reading for its payload layout |
| **D. Trigger from the iroh relay** | Fork `iroh-relay` so it calls the push relay when a peer dials a node that isn't connected | Relay links endpoint IDs to push tokens | Must self-host relays | High. n0's code has nothing for push (`gh search code "push notification"`/`apns` in `n0-computer` returns nothing), so this is a fork |
| **E. UnifiedPush (Android only)** | Let users pick a distributor instead of the foreground service | Good; user chooses the server | None for Waft beyond a push sender endpoint | Medium; Android only, so it doesn't solve iOS |

**Recommendation:** stay with A now. Android already works without any server, and the 6-hour `dataSync` cap is handled. When the iOS build starts, build B, iOS first, with an encrypted payload that carries no file names or sizes, and make it a setting the user can turn off (as Session and SimpleX do), described honestly in the privacy text. Add FCM to Android only if users ask for a mode without the persistent notification; offer UnifiedPush next to it rather than FCM alone. Don't take C or D: they tie Waft to another stack or to running its own relays for little gain.

## Not verified

- The shipped Keet app binary (closed source): whether it includes Firebase, and whether it subscribes to FCM topics. An APK inspection would settle it.
- Who operates Keet's blind peers and push gateways.
- Whether Apple's and Google's store disclosure rules require Keet to list push tokens; I report only what the listings say.
- Briar Mailbox and Briar's background service details (not on the manual page I read).
