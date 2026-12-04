# Contact discovery and invites (address books, pickers, previews, long-lived links, croc)

Question: how could more people find each other on Waft and pair? Five ideas: (1) address-book discovery, "see which of my contacts use Waft"; (2) inviting from the system contact picker or share sheet; (3) a rich preview card for the invite link; (4) invites that last long enough for someone to install Waft days later; (5) what to take from croc, including word codes instead of 8-character codes.

Checked 2026-12-04 against Waft's code at `main` (c95000d plus the working tree), the official Android, Google Play, Apple, Signal, Telegram, WhatsApp, Twilio and Firebase pages, RFCs, two papers, and croc's source. GitHub links are pinned to the commit read that day: croc `c67cf00`, schollz/pake `eab68c8`.

**Short answer:** do (2) and (3): add a share-sheet button for the invite link and a static preview card on `/pair` and `/receive`. Both are cheap and need no permission and no server. Change (4) only in one way: a joiner who opens a link while the host is offline keeps trying, as the Outbox does, rather than links living for days. Skip (1). It needs phone numbers, a directory server, SMS checks and a Play Console declaration, all against Waft's "no account" design. Skip croc interop and croc's design, since Waft already has the same structure on a stronger base. Word codes are optional; if Waft adopts them, use 4 words from EFF's short list, which keeps today's entropy.

## 0. What Waft has today

| Fact | Source |
|---|---|
| A Contact is a paired device keyed by its iroh endpoint id (`ContactId`). No account, no phone number | [contacts.rs:30–33](../../crates/waft-core/src/contacts.rs), [GLOSSARY.md](../../GLOSSARY.md) "Contact" |
| Pairing runs SPAKE2: short code, invite link, or Nearby | [ADR 0005](../adr/0005-pake-pairing.md) |
| Short code: 8 characters from a 30-symbol alphabet (`23456789ABCDEFGHJKMNPQRSTVWXYZ`) | [pairing.rs:36–37](../../crates/waft-core/src/pairing.rs) |
| The rendezvous key is derived from the code's first 4 characters only, and published via mDNS/DNS | [pairing.rs:250–259](../../crates/waft-core/src/pairing.rs); ADR 0005 "Invite name" |
| One try per invite. 20 misses withdraw every open invite (`MAX_WRONG_TOKENS`) | [pairing.rs:41, 183–215](../../crates/waft-core/src/pairing.rs) |
| Invite link = `https://usewaft.app/pair#` + base64url JSON `{addr, token}`. The token is 16 random bytes in base32 | [pairing.rs:45, 117–122, 338–352](../../crates/waft-core/src/pairing.rs) |
| `addr` is a full iroh `EndpointAddr`: the device id **plus its relay URL and direct IP socket addresses** | [iroh-base 1.5.0 endpoint_addr.rs:42–62](https://docs.rs/iroh-base/1.5.0/src/iroh_base/endpoint_addr.rs.html) |
| An invite lasts 10 minutes (`INVITE_TTL_MS`). Open invites live only in memory (`Vec<Invite>`), and the code's rendezvous endpoint shuts down at expiry | [pairing.rs:31, 104–111, 354–363](../../crates/waft-core/src/pairing.rs) |
| The host must answer within 120 s (`ANSWER_TIMEOUT`) | [pairing.rs:33](../../crates/waft-core/src/pairing.rs) |
| The endpoint uses `presets::N0`, which publishes to pkarr/DNS, so a device can be dialled by id alone | [net.rs:50–52](../../crates/waft-core/src/net.rs) |
| The Add Contact sheet shows the link as a QR code with a Copy button. There is no share sheet | [AddContactSheet.tsx:107–130](../../src/components/sections/AddContactSheet.tsx), [ShareLink.tsx](../../src/components/sections/ShareLink.tsx) |
| Android verifies App Links for `https://usewaft.app/receive` and `/pair`, plus a `waft://` scheme. `assetlinks.json` is published | [AndroidManifest.xml:51–64](../../src-tauri/gen/android/app/src/main/AndroidManifest.xml), [site/public/.well-known/assetlinks.json](../../site/public/.well-known/assetlinks.json) |
| There is no `apple-app-site-association` (and no iOS app) | `git ls-files` finds none |
| Desktop can't open `waft://` links: "only Android opens waft:// links; desktop needs the deep-link plugin" | [external.rs:68](../../src-tauri/src/external.rs) |
| In a browser, `/pair#…` opens the web app, which pairs right there and also offers "Open in app" (`waft://pair#…`) | [wasm-adapter.ts:50–60](../../src/core/wasm-adapter.ts), [ExternalLinks.tsx:110–122](../../src/components/sections/ExternalLinks.tsx) |
| `/pair` and `/receive` are copies of the web app's `index.html` | [site/scripts/assemble.mjs:19–24](../../site/scripts/assemble.mjs) |
| That page has a `<title>` and a meta description but no Open Graph tags. The marketing site has them, with `og:image` = `/social.png` (1280×640) | [index.html:7–8](../../index.html), [BaseLayout.astro:34–39](../../site/src/layouts/BaseLayout.astro) |
| Android `targetSdk = 37` (Android 17) | [build.gradle.kts:37](../../src-tauri/gen/android/app/build.gradle.kts) |
| The Wormhole code uses the PGP word list: nameplate plus 2 words (16 bits) | [wormhole/words.rs:1–4, 526–531](../../crates/waft-core/src/wormhole/words.rs) |

## 1. Address-book contact discovery

### How others do it

| Approach | How it works | Source |
|---|---|---|
| Raw upload (WhatsApp) | "You can use the contact upload feature and provide us … with the phone numbers in your address book on a regular basis", including non-users | [WhatsApp Privacy Policy](https://www.whatsapp.com/legal/privacy-policy), "Your Connections" (as served 2026-12-04) |
| Raw upload (Telegram) | "We ask your permission before syncing your contacts." Telegram stores "your up-to-date contacts" (number and name) to notify you when one signs up, and uses "anonymized sets of phone numbers" to rank who to invite | [Telegram Privacy Policy §3.4](https://telegram.org/privacy) |
| Hashed numbers | Doesn't work: "There are only roughly 10^10 phone numbers … Inverting these hashes is basically a straightforward dictionary attack. It's not possible to 'salt' the hashes" | [Signal, "The Difficulty Of Private Contact Discovery" (2014)](https://signal.org/blog/contact-discovery/) |
| Hashed numbers, measured | Hagen et al. queried "10% of US mobile phone numbers for WhatsApp and 100% for Signal" with few resources, and showed "hashing-based contact discovery protocols are severely broken", using an improved rainbow table for phone numbers | [NDSS 2021, "All the Numbers are US"](https://www.ndss-symposium.org/ndss-paper/all-the-numbers-are-us-large-scale-abuse-of-contact-discovery-in-mobile-messengers/) |
| PSI / OPRF | Private set intersection, with oblivious PRF evaluation, checks "1024 client contacts against a large-scale database with 2^28 entries" in 2.92 s online on Wi-Fi. A research prototype integrated into Signal's client | [Kales et al., USENIX Security 2019](https://www.usenix.org/conference/usenixsecurity19/presentation/kales) |
| Secure enclave (Signal) | Server-side SGX enclave with remote attestation, so "the code which is running in the enclave is the same as the expected published open source code", plus oblivious (memory-access-hiding) lookups | [Signal 2017](https://signal.org/blog/private-contact-discovery/); Path ORAM since 2022: [Signal 2022](https://signal.org/blog/building-faster-oram/); source [ContactDiscoveryService-Icelake](https://github.com/signalapp/ContactDiscoveryService-Icelake) (AGPL-3.0) |
| Usernames (Signal) | Optional, unique, "must have two or more numbers at the end". You "will still need a phone number to register". Usernames are stored so that Signal "can't easily see or produce the username if given the phone number" | [Signal 2024](https://signal.org/blog/phone-number-privacy-usernames/) |

None of the private approaches applies to rate-limiting enumeration. Hagen et al. show crawling works against Signal too: a set intersection hides your query, not the directory.

### Platform rules

- **Google Play, new in 2026.** For apps targeting Android 17 (API 37+), `READ_CONTACTS` is allowed only "if the Android Contact Picker is not sufficient for your app to provide core functionality". It needs a Play Console declaration, prompted from September 2026 and mandatory from **27 January 2027**. "Friend matching/search … notifying the user which of their real-world contacts are already using the platform" is one of the use cases the form lists. "User-initiated device contact selection" (inviting, sharing a file with a specific user) is another, and the picker covers that one ([Understanding restricted permissions](https://support.google.com/googleplay/android-developer/answer/16935362?hl=en)). Waft targets 37, so this applies.
- **Play User Data policy.** "Phonebook, contacts" are personal and sensitive data. Unexpected collection needs an in-app prominent disclosure that is "displayed in the normal usage of the app" and comes before the permission, followed by affirmative consent. The violation examples include "an app that accesses a user's phone or contact book data and doesn't treat this data as personal or sensitive" ([User Data](https://support.google.com/googleplay/android-developer/answer/10144311?hl=en)).
- **Play Data safety.** Uploading contacts is "collection" of the Contacts data type. Only on-device processing, or end-to-end encrypted data, is exempt ([Data safety](https://support.google.com/googleplay/android-developer/answer/10787469?hl=en), "Not in scope for data collection").
- **Apple.** Data minimisation: "Where possible, use the out-of-process picker or a share sheet rather than requesting full access to … Contacts" (5.1.1(iii)). Don't use Contacts data "to build a contact database for your own use" (5.1.2(iv)). Don't message people from Contacts except "at the explicit initiative of that user on an individualized basis", and offer no Select All (5.1.2(v)) ([App Review Guidelines](https://developer.apple.com/app-store/review/guidelines/)). `NSContactsUsageDescription` is required for Contacts APIs ([docs](https://developer.apple.com/documentation/bundleresources/information-property-list/nscontactsusagedescription)).
- **iOS 18 limited access.** A person can share only a subset (`CNAuthorizationStatus.limited`). Apps add more people with `ContactAccessButton` or `contactAccessPicker(isPresented:completionHandler:)` ([limited](https://developer.apple.com/documentation/contacts/cnauthorizationstatus/limited), [ContactAccessButton](https://developer.apple.com/documentation/contactsui/contactaccessbutton), [contactAccessPicker](https://developer.apple.com/documentation/swiftui/view/contactaccesspicker(ispresented:completionhandler:))). Discovery would see only the subset someone chose.

### Phone ownership (needed for any directory)

A directory must check that a user owns the number they register, or anyone could claim your number. That means SMS one-time codes. Twilio Verify charges "$0.05 per successful verification + $0.0083 per SMS (US)", and "message attempts are always charged" ([Verify pricing](https://www.twilio.com/en-us/verify/pricing)). SMS pumping fraud "happens when fraudsters take advantage of a phone number input field to receive a one-time passcode". The operator inflates traffic "and the fraudsters get a share of the generated revenue". One sign is OTPs sent to "a block of adjacent numbers" with no completed verification ([Twilio: SMS pumping](https://www.twilio.com/docs/glossary/what-is-sms-pumping-fraud)).

### What Waft would need

Phone numbers (or emails) as a new identity, which Waft doesn't have. A directory server mapping number to device key, which Waft doesn't run. SMS verification with fraud controls, paid per user. A private lookup (enclave or PSI) plus rate limits against crawling. A `READ_CONTACTS` declaration, a prominent disclosure and a "Contacts collected" Data safety entry. And an iOS limited-access path.

**Verdict: not effective for Waft.** It turns a no-account P2P app into an account service with recurring per-user cost, the attack surface Hagen et al. measured, and a privacy story that contradicts the product. The Play policy now actively steers apps like Waft to the picker.

## 2. Invite from the contact picker or share sheet (no permission)

### What the platforms give

- **Android Sharesheet**: `ACTION_SEND` with `EXTRA_TEXT`, `type = "text/plain"`, wrapped in `Intent.createChooser()`. It is designed for "sharing a URL with a friend" and suggests direct-share targets ([Send data to other apps](https://developer.android.com/training/sharing/send)). The user picks the person inside Messages, WhatsApp, Signal or email, so **Waft never sees who**.
- **SMS or email to a picked person**: `ACTION_SENDTO` with `smsto:` (only SMS apps) or `mailto:` (only email apps) ([Common intents](https://developer.android.com/guide/components/intents-common)). URI bodies are standard: `body` for `sms:` ([RFC 5724](https://www.rfc-editor.org/rfc/rfc5724)) and for `mailto:` ([RFC 6068](https://www.rfc-editor.org/rfc/rfc6068)).
- **Android contact picker**: legacy `ACTION_PICK` with `Contacts.CONTENT_TYPE` grants "temporary permissions to read that contact … even if your app doesn't include the READ_CONTACTS permission" ([Common intents](https://developer.android.com/guide/components/intents-common)). On Android 17 the new picker (`ACTION_PICK_CONTACTS`, choose fields such as phone or email) returns a session URI with temporary read access ([Contact picker](https://developer.android.com/about/versions/17/features/contact-picker)). For apps targeting 17+, `ACTION_PICK` is upgraded to the new UI automatically ([Play help](https://support.google.com/googleplay/android-developer/answer/16935362?hl=en)).
- **iOS**: `CNContactPickerViewController`: "does not need access to the user's contacts and the user will not be prompted" ([docs](https://developer.apple.com/documentation/contactsui/cncontactpickerviewcontroller)). Messaging the picked person must follow 5.1.2(v) above.

### How Waft would build it

- **Android**: add one `@Command fun shareText(invoke)` to `WaftPlugin.kt` that starts `createChooser(ACTION_SEND text/plain)`, the same shape as the existing `openFile`/`openReceived` commands ([WaftPlugin.kt:397–430](../../src-tauri/gen/android/app/src/main/java/app/usewaft/android/WaftPlugin.kt)). About 10 lines of Kotlin, plus one `Platform` method and a Share button beside Copy in `ShareLink`. A contact picker would be one more `startActivityForResult` command, like `pickFiles` (lines 278–313). A third-party `tauri-plugin-sharesheet` 0.0.1 also exists ([GitHub](https://github.com/buildyourwebapp/tauri-plugin-sharesheet)). Waft already has its own plugin, so the code is shorter written there.
- **Desktop**: Tauri has no official share plugin. The search turned up only community ones, and I did not check the official plugin list against all of them. Keep Copy, and add an "Email" action that opens a `mailto:?body=<link>` URL through `tauri-plugin-opener`, which is already a dependency ([Cargo.toml:38](../../src-tauri/Cargo.toml)).
- **Browser**: `navigator.share()` where available. MDN marks it "Limited availability" and secure-context only ([MDN](https://developer.mozilla.org/en-US/docs/Web/API/Navigator/share)).

### Cost, abuse, privacy, store policy

No permission, no server and no data collected, so no Data safety change. Apple's data-minimisation guideline recommends exactly this. A contact picker adds a step without adding privacy beyond the share sheet, because the share sheet's apps already have their own pickers. Its only gain is prefilling an SMS recipient.

**Verdict: effective.** Build the share sheet, skip the contact picker. Note that a 10-minute link sent by message often expires before it is read (see §4).

## 3. A rich preview for the invite link

### How previews are built

- **Open Graph**: `og:title`, `og:type`, `og:image`, `og:url` in the page `<head>` ([ogp.me](https://ogp.me/)).
- **iMessage**: uses `og:title`/`og:image`. Previews "do not follow `meta` redirects, nor run JavaScript". Images ≥ 900 px wide, the main resource ≤ 1 MB ([TN3156](https://developer.apple.com/documentation/technotes/tn3156-create-rich-previews-for-messages)). Apps can supply `LPLinkMetadata` themselves to the share sheet ([LPLinkMetadata](https://developer.apple.com/documentation/linkpresentation/lplinkmetadata)).
- **Signal**: the *sender's* app fetches the page through a proxy that hides its IP, and "the Signal service never has access to the URL" ([Signal 2019](https://signal.org/blog/i-link-therefore-i-am/)).
- **Slack**: "Slack crawls the URL, looks for common OpenGraph and X … Card metadata". "Our servers must fetch every URL in a message" ([Slack unfurling](https://docs.slack.dev/messaging/unfurling-links-in-messages)).
- **Telegram**: clients call `messages.getWebPagePreview` with the message text, so Telegram's servers build the preview ([API](https://core.telegram.org/method/messages.getWebPagePreview)).
- **WhatsApp/Meta**: Meta recommends images of at least 1200×630 ([Images in Link Shares](https://developers.facebook.com/documentation/sharing/webmasters/images/)). Whether WhatsApp's sender device or its server fetches previews: **unverified** (the current encryption white paper text I extracted doesn't cover it).

### Why the card can only be generic

The fragment is "reserved for client-side processing". The HTTP target URI "excludes the reference's fragment component" ([RFC 9110 §7.1](https://www.rfc-editor.org/rfc/rfc9110#section-7.1)), and the fragment "is dereferenced solely by the user agent" ([RFC 3986 §3.5](https://www.rfc-editor.org/rfc/rfc3986#section-3.5)). So usewaft.app never receives the token, and a preview crawler gets the same page for every invite. It can't show who invited you or when the invite expires.

Caveat: this protects the token from Waft's web server, not from the chat service. The fragment is in the message text, so Slack's and Telegram's servers see the whole link, since they process message text server-side.

### What Waft would build

Add `og:title` ("Pair with Waft"), `og:description`, `og:image` (an absolute URL to an image ≥ 1200×630; `social.png` is 1280×640 and fits), `og:url` (without the fragment) and `twitter:card` to the web app's `index.html`. `/pair` and `/receive` are copies of that file, so both get the tags. Use the image's absolute `https://usewaft.app/...` URL so the desktop build, which uses the same file, is unaffected. Optionally give `/pair` its own title at assemble time (`assemble.mjs:24`).

**Verdict: effective and cheap,** a few lines of HTML. It makes the link look trustworthy in chats. Don't try to personalise it.

## 4. Long-lived (asynchronous) invites

### Security of a long TTL

- **Guessing**: the link's PAKE password is the 26-character base32 token from 128 random bits. Its first 4 characters (20 bits) go out in clear as the invite name (`invite_name`, pairing.rs:250–253), leaving about 108 secret bits. With one try per invite and no offline test, a longer TTL doesn't make guessing feasible.
- **Leaks are the real risk.** The ADR says whoever holds the link "can use it, or stand in the middle of it, before it is used up; the inviting user's accept is then the only check". A link that lasts days sits in chat histories, backups and chat servers (§3), so the exposure window grows with the TTL.
- **The link reveals the host's IP addresses.** `addr` includes direct socket addresses (§0). A long-lived link spreads them further, and they go stale. With `presets::N0` the link could carry only the device id and resolve addresses at dial time.
- **The short code must stay short-lived.** Its secret is 19.6 bits, and its rendezvous endpoint stays published while it is open. A long-lived invite should be link-only.

### The host must be online

Pairing dials the host's endpoint and waits up to 120 s for its user's answer. An Android host stays reachable only while its foreground service runs, which happens when it has contacts or Discoverability is `everyone` ([lib.rs:368–370](../../src-tauri/src/lib.rs)). A brand-new user with no contacts is likely offline when the link is opened. A longer TTL alone doesn't fix that.

### Install, then open the link

- **Android App Links**: verified links open the app directly ([About App Links](https://developer.android.com/training/app-links/about)). Waft already has them for `/pair`. Before installing, the link opens in the browser, and the web app can already pair there (§0).
- **Deferred deep linking**: Firebase Dynamic Links, which provided "a continuation of journey after downloading and installing", shut down on 25 August 2025 ([FAQ](https://firebase.google.com/support/dynamic-links-faq)). On Android, the Play Install Referrer API returns a referrer string from the Play Store link. It is "available for 90 days" ([library](https://developer.android.com/google/play/installreferrer/library)). Putting the token there sends it through Google Play's servers, and it only covers Play installs.
- **iOS Universal Links**: need an `apple-app-site-association` file in `/.well-known/` and the entitlement. Apple's CDN fetches the file ([Supporting associated domains](https://developer.apple.com/documentation/xcode/supporting-associated-domains)). Waft has neither, since there is no iOS app.
- **Desktop**: links don't open the app until Waft adds `tauri-plugin-deep-link` (desktop delivers links "as a command line argument" and integrates with single-instance) ([Tauri deep linking](https://v2.tauri.app/plugin/deep-linking/)).

### What Waft would build

1. A "pending pairing" on the joiner's side: when the host is unreachable, keep the parsed link and retry when the host comes online, as the Outbox does. The host's prompt appears then. This solves "installed days later" without making the window much longer.
2. Persist open invites, which are memory-only today, and offer an explicit longer TTL (for example 24 h) for link invites only, with the id-only address.
3. Skip deferred deep links. After installing, the user taps the link again or uses "Open in app" on the `/pair` page that is already there.

**Verdict: partly effective.** The pending-pairing retry is worth building. Multi-day TTLs mostly add leak exposure and still fail when the host is offline.

## 5. croc

### How croc's code works (MIT)

| Fact | Source |
|---|---|
| Licence MIT. "Provides end-to-end encryption (using PAKE)"; "p2p with relay fallback" | [LICENSE](https://github.com/schollz/croc/blob/c67cf0002e0ca6d9bf25dcd1b5c21633b76b16f4/LICENSE), [README.md:18–19, 229](https://github.com/schollz/croc/blob/c67cf0002e0ca6d9bf25dcd1b5c21633b76b16f4/README.md#L18) |
| Default code: three words from a 7,223-word list | [codephrase.go:18, 122–125, 203–215](https://github.com/schollz/croc/blob/c67cf0002e0ca6d9bf25dcd1b5c21633b76b16f4/src/codephrase/codephrase.go#L122) |
| Split: **first word → relay room** = `hex(SHA-256(word + "croc"))`; **last two words → PAKE password**. Legacy codes use the first 4 bytes as the room and bytes after the fifth as the password | [codephrase.go:241–269](https://github.com/schollz/croc/blob/c67cf0002e0ca6d9bf25dcd1b5c21633b76b16f4/src/codephrase/codephrase.go#L241) |
| PAKE: schollz/pake v3, "derived from … Boneh and Shoup's … 'PAKE2' protocol", curves `p521, p256, p384, siec, ed25519`. croc's default is `p256`. Identities bind purpose and room; keys come from HKDF-SHA256 | [pake README.md:8](https://github.com/schollz/pake/blob/eab68c87da83dbb0f18d3d58f3a322633a4a2732/README.md#L8), [pake.go:163–164](https://github.com/schollz/pake/blob/eab68c87da83dbb0f18d3d58f3a322633a4a2732/pake.go#L163); [cli.go:219](https://github.com/schollz/croc/blob/c67cf0002e0ca6d9bf25dcd1b5c21633b76b16f4/src/cli/cli.go#L219); [pakekey.go:54–75, 113](https://github.com/schollz/croc/blob/c67cf0002e0ca6d9bf25dcd1b5c21633b76b16f4/src/pakekey/pakekey.go#L54) |
| Relay: TCP `croc.schollz.com:9009`, default relay password `pass123`. Rooms live up to 3 h. Public transfers pick from a three-relay pool by SHA-256 of the code | [constants.go:21–24](https://github.com/schollz/croc/blob/c67cf0002e0ca6d9bf25dcd1b5c21633b76b16f4/src/models/constants.go#L21), [tcp/defaults.go:13](https://github.com/schollz/croc/blob/c67cf0002e0ca6d9bf25dcd1b5c21633b76b16f4/src/tcp/defaults.go#L13), [README.md:346–351](https://github.com/schollz/croc/blob/c67cf0002e0ca6d9bf25dcd1b5c21633b76b16f4/README.md#L346) |
| Optional `--confirm`: two verification words (a SAS adapted from ZRTP's PGP lists) | [README.md:357–365](https://github.com/schollz/croc/blob/c67cf0002e0ca6d9bf25dcd1b5c21633b76b16f4/README.md#L357), [sas.go:1–3](https://github.com/schollz/croc/blob/c67cf0002e0ca6d9bf25dcd1b5c21633b76b16f4/src/sas/sas.go#L1) |
| Word list: Google 10000-English no-swears subset. Its notice says "I do not recommend using this data for commercial purposes without licensing it from the Linguistic Data Consortium". The older EFF Short Wordlist #1 (1,296 words) is CC BY 4.0 | [wordlists/README.md](https://github.com/schollz/croc/blob/c67cf0002e0ca6d9bf25dcd1b5c21633b76b16f4/src/codephrase/wordlists/README.md), [google-LICENSE.md](https://github.com/schollz/croc/blob/c67cf0002e0ca6d9bf25dcd1b5c21633b76b16f4/src/codephrase/wordlists/google-LICENSE.md) |

### Compared with Waft and Magic Wormhole

| | Public part (finds the peer) | Secret part (PAKE) | Who allocates the public part |
|---|---|---|---|
| Waft short code | 4 chars, 19.6 bits; key published on DNS/mDNS | 4 chars, 30⁴ = 810,000 (19.6 bits) | Random; collisions 1 in 810,000 (ADR 0005) |
| Magic Wormhole default | numeric nameplate | 2 PGP words, "16 bits", "a 1-in-65536 chance" per attempt | The mailbox server ([welcome](https://magic-wormhole.readthedocs.io/en/latest/welcome.html), [API: "NNN-code-words" … "PGP wordlist"](https://magic-wormhole.readthedocs.io/en/latest/api.html)) |
| croc default | 1 word, ~12.8 bits; the relay sees SHA-256(word+"croc"), which it can invert by trying 7,223 words | 2 words, ~25.6 bits | Random; the relay keeps rooms |

All three share one structure: a public locator and a secret PAKE half, one-time use, SPAKE2 or a relative. Waft's ADR made the same split as croc, for the same reason: the locator is public.

### Verdicts

- **(a) Copy croc's design: no.** Waft already has its structure, plus a proper SPAKE2 crate, peer identities bound into the exchange, one-try invites, and confirmation digits. croc's relay is its own TCP service. Waft would gain nothing.
- **(b) croc interop: no.** It would mean writing croc's relay protocol, pake v3 (P-256 PAKE2) and croc's framing and encryption in Rust. That is allowed (MIT, with credit), but it serves a CLI audience. Magic Wormhole, already built, covers the "talk to other tools by code" need.
- **(c) Word codes instead of 8 characters: optional.** The rule from ADR 0005: the public half must be random and big enough that open codes rarely collide (there is no server to allocate a nameplate), and the secret half must make one online guess hopeless. Today both halves are 19.6 bits. Equivalents:
  - **EFF short list (1,296 words, 10.3 bits each), 4 words**: 2 public words (1,679,616 ≈ 20.7 bits) and 2 secret words (20.7 bits). A little stronger than today on both halves, easy to say aloud, and CC BY 4.0, so it needs attribution. **Best fit if words are wanted.**
  - PGP list (already in `words.rs`, 8 bits per word): matching today needs 5–6 words (for example 3 public, 24 bits, plus 3 secret, 24 bits). Too long.
  - croc's 3-word shape, with 1 public word, would make code collisions common at any real scale, and the Google list's notice discourages commercial use. Avoid.

  The secret half doesn't need more than about 20 bits: one try per invite gives an attacker roughly a 1-in-a-million chance per invite, and the users comparing six digits catches someone who knows the whole code. Words cost more screen space and typing, and they only help when a code is read aloud. The QR code and link already cover most pairings. If Waft switches, it is a wire change with no version negotiation (ADR 0005 "Consequences").

## Recommendations, ranked

1. **A Share button for invite and share links** (Android Sharesheet via `WaftPlugin.kt`, `navigator.share` on the web, `mailto:` on desktop). Small, no permission, no Data safety change, and the platforms recommend it.
2. **Static Open Graph tags on `/pair` and `/receive`** (title, description, an absolute `og:image` ≥ 1200×630, `twitter:card`). A few lines; a generic card is all the fragment allows.
3. **A pending pairing on the joiner's side**: retry an invite link while the host is offline, as the Outbox does. Persist link invites, and optionally offer a longer link-only TTL with an id-only address. This solves "installed later" better than a multi-day TTL.
4. **The desktop deep-link plugin**, so `usewaft.app/pair` and `waft://` links open the desktop app. That completes the existing App Links work.
5. **Word codes (4 EFF short words)**: only if users find 8 characters hard to say aloud. Same entropy as today.
6. **Don't build**: address-book discovery (needs numbers, a directory, SMS checks and a `READ_CONTACTS` declaration for Waft's target SDK), a contact picker on its own, croc interop, croc-style codes, or deferred deep linking.

Aside: the same Play page brings a parallel **`ACCESS_LOCAL_NETWORK`** policy for apps targeting 17+. Its declaration prompts start June 2027, and compliance is mandatory from 25 August 2027 ([Play help](https://support.google.com/googleplay/android-developer/answer/16935362?hl=en)). Waft requests that permission ([AndroidManifest.xml:9](../../src-tauri/gen/android/app/src/main/AndroidManifest.xml)) for Nearby, so it will need a declaration.

## Not verified

- Who fetches WhatsApp link previews (the sender's device or a server), and WhatsApp's image limits.
- Whether Android System WebView (Waft's Android UI) implements `navigator.share`. The recommendation uses a native intent anyway.
- Signal CDSI's current rate limits and deployment details beyond the blog posts and the repo's existence and licence.
- Whether Google approves "Friend matching/search" declarations for an app like Waft. The page lists it as a use case but gives no approval criteria.
- Whether schollz/pake has had an independent audit. Its README doesn't mention one.
- Official Tauri share or contact-picker plugins: only community plugins turned up in search, and I didn't check the official plugin list exhaustively.
