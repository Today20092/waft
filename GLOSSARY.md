# Glossary

**Contact**: a paired device, mine or someone else's, that this device trusts by its device key. Can be renamed (locally), blocked or forgotten. A send from a contact always asks first; only my own devices send without asking (#308). In code: `Contact`, `ContactKind`.

**My device**: a Contact of kind `myDevice`: another device the same person owns, confirmed on both devices (ADR 0011). Listed first; files from it can arrive without asking. In code: `ContactKind::MyDevice`, `MyDeviceRequest` while one side waits.

**My devices**: the group of a person's devices. It stays the same on every device in it: adding or removing a device on one changes it on all (`my_devices::Group`).

**Face**: a static Waftling animal, a photo or a device icon. Waft saves a new device’s animal on first use. Previously saved characters, emoji and initials keep their picture. Each of My devices can have its own face or share one (ADR 0017). In code: `faces`, `set_device_face`, `Settings.same_face`.

**Shared devices**: a Person contact's My devices, as they shared them, so the Devices map can show them. Each says whether it holds sends (`holds`). In code: `SharedDevice`, `Contact.devices`.

**People**: the tab that lists "Your devices" (My devices) first, then contacts; it replaces the Contacts and Devices tabs (ADR 0014).

**Devices map**: People's picture of My devices and contacts' devices, with each link marked direct, relay or offline (`Contact.route`).

**Pairing**: the handshake that makes two devices Contacts: a PAKE and a proof of the shared key over PeerDrop v2 (`x-pake-pair` and `x-short-code`; ADR 0005, ADR 0022). Started by spoken code (on the same Wi-Fi), invite link or QR code (from anywhere), or Nearby request; by code or from Nearby, both screens also show the same six digits to compare. Pairing ends by handing Contacts one new or updated Contact; it keeps no Contact state of its own. In code: `Pairing`, `PairRequest`.

**Invite link**: a one-time, expiring link that starts Pairing with this device. Not the same as a Link share, which sends files.

**Nearby**: unpaired Waft, LocalSend and PeerDrop devices on the same local network. Waft and PeerDrop devices are found by mDNS, LocalSend devices by LocalSend's multicast announcements; all share one list. With a Peer link, Waft devices heard over Bluetooth join it, each listed once however it was found.

**Offline network**: a Wi-Fi network without internet that an Android phone hosts (`startLocalOnlyHotspot`, with a Wi-Fi Direct group as a fallback on Android 10+), for devices that share no network. The other device joins it by scanning a Wi-Fi QR code with its camera; Nearby and direct transfers then run over it unchanged. A Peer link hosts one by itself for a single send, with no QR code. In code: `start_hotspot`, `Hotspot`.

**Peer link**: how two phones with no network in common send: they find each other over Bluetooth, the sender hosts a Wi-Fi network and hands over its password encrypted, and the receiver joins for that one transfer (ADR 0025). Contacts find each other this way even when hidden from strangers (`Contact.over_bluetooth`). On Android 10 and later, both people turn on Find phones over Bluetooth and keep Waft open. Android asks the receiver to join the temporary network. In code: `peer_link`, `PeerLink`.

**LocalSend device**: a Nearby device running LocalSend. It can send and receive, never be paired; its offers always ask. In code: `NearbyApp::LocalSend`.

**PeerDrop app**: a program that speaks PeerDrop, the open protocol Waft speaks (ADR 0022, `docs/protocol/`). It is never paired. Without an app token it can only offer, from the local network, and always asks. In code: `NearbyApp::PeerDrop`.

**App token**: what lets one program do one thing: send into one folder here, or fetch one file or folder. The owner makes it under Settings > App access and can remove it, which also stops what it is running. The program holds it as a link. In code: `AppToken`, `app_tokens.rs`.

**Discoverability**: who sees this device in Nearby: `everyone`, `contactsOnly`, or `off`. With `contactsOnly` and `off` the device still listens, so Contacts resolve it on the LAN. LocalSend devices see this device, and can send to it, only with `everyone`.

**Transfer**: one send or receive of a set of items, identified by a `TransferId` from start to finish. The core keeps a `TransferStatus` of each running and recently finished one and sends them all on every change (progress alone goes as a delta), and each ends with an outcome: completed, cancelled or failed.

**Question**: something the core waits on the user for: an incoming offer, a pair request, or a receive conflict. The core keeps the open ones (`questions`) and sends them all whenever one opens or closes; the UI shows the oldest of each kind and answers with its command. An offer closed without an answer is _put off_: it stays open in the core, and History lists it under Needs attention (`usePrompts`, `putOff`).

**Recipient**: who a send goes to: a Contact, a Nearby device, a Link, or a Wormhole code.

**Receive target**: where one receive's files land: a folder the core writes (desktop), or a `FileSink` the host writes (the page in the browser, Downloads or a picked folder on Android). The core asks it which names exist and decides, once for every host, what a taken name becomes: it asks keep both or replace (`receiveConflict`), and keep both saves "name (1).ext". The UI names it with `ReceiveSink` (`downloadDir`, `directory`, `browser`); the core turns that into a `transfer::Target`. Names that differ only in case count as the same name.

**Leg**: one Recipient's part of a send (or a receive's one sender). A Transfer to three Contacts runs three legs at once; their ends decide its outcome.

**Carrier**: the protocol that moves one leg's bytes: PeerDrop (Contacts, Nearby Waft devices, Request links, Holders and other PeerDrop apps), iroh (Link shares and `sendme` tickets), LocalSend or Magic Wormhole (through PeerDrop's `peerdrop-wormhole` crate; ADR 0009, ADR 0022). The remaining direct adapters are being retired under [ADR 0026](docs/adr/0026-peerdrop-first.md). Carriers only report; the Transfer state machine turns reports into events and History. In code: `transfer::carrier`.

**Route**: how a Transfer's bytes travel: `local` (same network), `direct` (hole-punched across networks) or `relay` (through a relay that sees only encrypted traffic).

**Own relay**: a relay the person added in Settings, Advanced. It stands in while n0's relays can't be reached, and the list syncs across My devices (ADR 0028). `waft-holder` can run one for its owner's devices (`docs/holder-relay.md`). In code: `net::own_relays`, `Settings.relays`, `relay_server`.

**Sealed send**: a send encrypted before it goes into the blob store, so a device can keep and serve it without reading it (ADR 0012). A signed header, sealed to each of the recipient's devices, carries the key and the real names; the recipient checks the sender's signature, never whoever served the bytes. In code: `seal`, `Content::sealed`.

**Holder**: a desktop that keeps sealed sends for a device that is off and delivers them when it comes online (ADR 0013). It holds for its owner's devices, for its contacts' sends, or both, as its switches say; for strangers only as a Volunteer. With _Take sends right away_ on, my own devices hand it a send at once instead of first waiting for a wake, and on the same network copy it a send whose recipient hasn't answered yet; "Hand to …" does that for one send. While none of my devices holds, a phone offers "Let … hold it": one tap turns holding for My devices on at that desktop and hands it the waiting sends. In code: `holding`, `HeldStore`, `hold_right_away`, `Core::hand_to_holder`.

**Volunteer**: a headless Holder whose owner also lets strangers leave sends (#298), off by default. A stranger is anyone who is neither one of the owner's devices nor a contact it holds for. Strangers have their own budget of space, data, speed, people and hours, checked and charged before a byte is taken, and never use the room for trusted sends. In code: `held::volunteer`, `HeldFor::Strangers`, `Core::set_volunteer`.

**Standby copy**: a held send kept beside its sender's direct offer, not offered while the sender is online. An answer to the direct offer drops it; the sender going offline or releasing it lets the holder deliver it (ADR 0013). In code: `Hold.standby`, `OutboxEntry.alongside`.

**Held send**: a sealed send a holder keeps for one device until it is delivered, expires, or is removed; the sender's Outbox shows it as held. In code: `HeldSend`, `OutboxState::Held`. When one of the sender's or recipient's own desktops takes it, a second own desktop keeps a copy too (`HeldSend.copies`), and another of the recipient's devices may collect it instead (`IncomingOffer.insteadOf`).

**Receipt**: the recipient's signed word that it has a held send, made with its device key. The holder only passes it on, and the recipient also sends it straight to the sender. The sender closes a held send as delivered only on a receipt that checks out (ADR 0013, "custody of a held send"). In code: `wire::Receipt`, `HeldEnded.receipt`.

**Outbox**: sends waiting for an offline Contact. A send to a Contact that is offline goes there by itself (the send returns its entry instead of a Transfer); the core delivers it when the Contact comes online. The UI only lists and cancels.

**Push ID**: a random name an Android phone gives only its Contacts, so their Outbox can ask api.usewaft.app to wake it through Google's push service when it is closed (ADR 0016). Not the push service's own token, which only the server knows. **Wake by push** is the setting that turns it on.

**Drop folder**: a folder on a desktop whose new files go to one Contact or My device by themselves, through the Outbox while it is offline. Its offers name it by a stable id and its folder name (`OfferMsg.drop_folder`). In code: `drop_folder`, `DropFolder`.

**Accepted Drop folder**: a contact's Drop folder the receiver said yes to: its later sends arrive unasked, into the folder chosen then. It is kept on the Contact (`Contact.accepted_drop_folders`), and only that contact's offers naming that id skip the ask. Stop (`stop_drop_folder`), blocking or forgetting the contact takes the yes back.

**Declined Drop folder**: a Drop folder whose receiver said no (`Reply::Declined`, sent only for an explicit no, never for a refusal like too many offers waiting, nor when nobody answered). The sender pauses it (`DropFolder.declined`): nothing goes, and its Outbox entries wait, until Try again (`resume_drop_folder`) sends what was saved meanwhile and asks again.

**Delivery**: what one recipient of a send got, named for the strongest proof there is (`Delivery`, `crates/waft-core/src/transfer/result.rs`): _delivered_ (their device confirmed the save), _received_ (their device has it but doesn't say it saved it: LocalSend, Wormhole, and a browser, which only asks for a download), _holder says_ (a holder's word), _served_ (downloaded from a link), _partial_ (some items), _unconfirmed_ (all bytes went, the last reply was lost), or why it didn't arrive. None says a person opened anything. The core decides it once; Send, History and notifications only count and word it.

**Delivery id**: names one send to one recipient across all its attempts, where a transfer id names a single attempt (ADR 0020). **Check delivery** asks the recipient's device how that delivery ended; it changes nothing there.

**History**: finished Transfers, newest first. The core records it from Transfer events; the UI lists and clears it. The History screen shows every Transfer in one of three places: _In progress_ (running, waiting or held), _Needs attention_ (a name conflict, a send that waited too long, or a row that ended badly or unconfirmed, until it is sent again or moved to Completed; `needs_attention` in the core) and _Completed_. The core says which (Activity).

**Activity**: where each send and receive is now, joined by the core from Transfers, the Outbox and History, which overlap (ADR 0024). One row for each recipient of each send says its place (running, waiting, asking, stuck, attention, completed, or left the Outbox) and names the transfer, Outbox entry and History row to show it from. In code: `Placed`, `CoreEvent::Activity`, `crates/waft-core/src/activity.rs`.

**Link/QR share**: a send to `Recipient::Link`: anyone with the URL (or its QR code) can receive, including in a browser. The URL arrives in a `linkReady` event.

**Request link**: the reverse of a Link share (#140): a link from `create_request_link` that lets anyone who opens it, in a browser or the app, send files to this device as `Recipient::Request`. Its sends are taken without asking until it expires (a day) or Waft closes. Not an Invite link: nobody is paired.

**Wormhole code**: a short, single-use code like `7-guitarist-revenge` that lets any Magic Wormhole app receive a send (or send to Waft). A send to `Recipient::Wormhole` gets its code in a `wormholeCodeReady` event; the Receive box takes a code like a link. A wrong code fails with `wrongCode`. In code: `wormhole`.

**Open at login**: desktop only. Waft starts when the user signs in, hidden in the tray, so Contacts can reach it. The OS keeps this switch (it is not in Settings), so turning it off in Task Manager or System Settings shows in Waft too. In code: `autostart`. First-run setup asks, switched on; installs from before that get one card on Send.

**Anonymous daily count**: at most one tiny report a day, only after the person shares it ("Share whether sends work"; Settings `usageCounts`): completed and failed sends since the last count, how they connected (`Method`, or delivered by a Holder), why some didn't go straight through (declined, network failure, handed to a Holder because the contact couldn't be reached, waited 7 days), how fast sends through the Outbox were confirmed, and bytes sent, rounded to 10 MiB, plus platform and version. No install ID, names, files or contacts. The core derives it from History, and from the Outbox what History doesn't keep; the desktop and Android shell sends it; the web app never does. In code: `usage`, `UsageReport`.
