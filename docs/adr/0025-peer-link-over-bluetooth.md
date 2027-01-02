# 0025: Phones with no shared network meet over Bluetooth and send over Wi-Fi

Status: accepted (2026-12-13). Issue #573, part of #572. Contacts (#576) added 2026-12-14.

## Context

Two phones with no network in common can already send: one hosts an Offline network and the other scans its QR code. The QR code carries two things: that the other phone is here, and how to join its Wi-Fi. Bluetooth LE can carry both, with no code to scan. It is too slow for files, so those still go over Wi-Fi (`docs/research/offline-phone-transfer.md`, §2.2 and §4).

Anyone within about 30 m can hear Bluetooth, answer on it, and replay what they heard. The Wi-Fi password must reach only the phone the user picked.

## Decision

### The seam

`PeerLink` (`crates/waft-core/src/peer_link.rs`) is a phone's radios: advertise and scan, carry one request and its answer, host or join a Wi-Fi network. The platform supplies it through `Platform::peer_link`; the default is none. Android 10 and later supply the first adapter (#574 and #575). iOS is planned in #252.

The adapter decides nothing. The core decides who is asked and answered, encrypts, lists devices, and says when Wi-Fi goes up and down. So both phones' systems share one set of rules, tested without a radio.

### A send, step by step

1. Both phones advertise and scan, only while Discoverability is `everyone` or `contactsOnly`, the user has turned on Bluetooth in Settings, and Waft is on screen.
2. Each asks the devices it hears who they are (a _probe_) and lists those that answer in Nearby. A device found by mDNS too is listed once, by its device key, and the network wins while it is there. A Contact isn't listed in Nearby: it shows as reachable wherever Contacts are.
3. The user sends to a device that only Bluetooth reaches. The sender hosts a Wi-Fi network. Only a send that someone starts does this, as the other phone asks its person: a queued send or a Drop folder waits until the Contact is online. If the link fails, a send to a Contact is queued.
4. The sender waits until iroh sees the hosted interface. It opens a session with the receiver, checks that it is the device the user picked, and hands over the network's name, its password and its one address on that interface. A Contact that refuses, or doesn't answer, may have just changed its hint or its Bluetooth address: the sender asks again each time it hears the Contact with a new one, for up to 10 seconds after the first failure. A send to anyone else fails at once.
5. The receiver joins. Its system may ask its person first. It answers that it joined and opens a PeerDrop v2 session to the sender over iroh. It sends an `x-waft-profile` message with `peerLink` set to the lowercase hex of this handover’s `eph_r`. The sender accepts it only on a connection from the expected device for this handover, and answers with an empty body. A simultaneous discovery probe or presence connection cannot take its place.
6. The Bluetooth handover proves proximity for that connection alone, even if iroh has already switched paths by the time PeerDrop checks. The normal offer runs on that connection: the receiver's person is asked, and files go as on any network.
7. However the send ends, the sender closes the connection and stops the network half a second later. The receiver leaves when the connection closes, or after a minute with no transfer.

A phone has one such link at a time. Only the send that started the link may use it. From the request until both ends release the route, a queued retry cannot use it even if mDNS or presence finds the other phone. A second manual send waits. A receiver gives a previous link half a second to close before answering "busy".

### Android Wi-Fi

The sender uses a local-only hotspot or a Wi-Fi Direct group. The receiver requests the named network with Android’s [Wi-Fi network request API](https://developer.android.com/reference/android/net/wifi/WifiNetworkSpecifier.Builder). It asks for WPA2 or WPA3 as specified, without requiring internet. Waft binds only its own process before asking iroh to refresh the sockets. It checks the advertised address against the Wi-Fi gateway or, if there is no default route, the DHCP server where Android exposes it. A different address ends the request.

Android may time out the chooser. A separate deadline also covers address assignment. Completion, cancellation, losing the network and closing the Activity release the request and Waft’s binding. The QR sheet and a single send cannot share credentials or stop one another’s networks.

### Bluetooth format

This uses only what both Android and iOS (CoreBluetooth) allow.

| What    | UUID                                   | Notes                                      |
| ------- | -------------------------------------- | ------------------------------------------ |
| Service | `30f2605b-7c40-4055-892a-fc89d3c80bff` | In the primary advertisement, to filter by |
| Request | `fee487a8-3e01-496d-a38c-b14fb11ed6c0` | Write with response                        |
| Answer  | `f534f067-b50c-4be3-ab4e-790eec9b8442` | Indicate, after the caller subscribes      |

- **Advertisement:** the service UUID and nothing else. An iPhone can't add data of its own.
- **Scan response, optional:** service data under the same UUID with an 8-byte hint. It is random, and new each time Waft becomes visible or the profile changes, when a Contact is blocked or removed, and every 15 minutes. It only says "ask again": anyone can copy it, so it never says who a device is, not even to Contacts, who recognise each other in the exchange below. The system's Bluetooth name is never changed.
- **Frames:** a message is cut to fit the connection (MTU less 3 bytes, at most 512). Each frame starts with a call number, which the caller picks and the answer repeats, and a flags byte: 1 for the first frame, 2 for the last (3 for both). The first frame then has the message's length as 4 bytes, big-endian. GATT keeps frames in order.
- **Limits:** a message is at most 24 KiB. A longer one, a frame out of place, or a disconnect ends the call. One request, one answer; the answer to a handover may take 90 seconds, as a person may be asked.

### Encrypted exchange

Numbers are single bytes. `|` joins. `seal` is ChaCha20-Poly1305.

```text
open      1 | 1 | intent | eph_i | marks               sender, or whoever probes
opened    1 | 2 | eph_r | seal(id_r | sig_r | card)
handover  1 | 3 | eph_r | seal(id_i | sig_i | body)
answer    1 | 4 | seal(answer)
refused   1 | 0
```

- **Keys:** `eph_i` and `eph_r` are new X25519 keys for each exchange. Each sealed part has its own key: HKDF-SHA256 of the shared secret, with salt `eph_i | eph_r` and info `"waft/peer-link/1 " | part`, where `part` is the message's second byte. Each key seals once, so the nonce is zero. An all-zero shared secret is refused.
- **Bound to everything before it:** a sealed part's associated data is every byte of the exchange sent so far, its own clear bytes included.
- **Who it is:** `id` is the device key, and `sig` its Ed25519 signature over `"waft/peer-link/1 signed\0" | part | eph_i | eph_r | (id_r, in a handover) | what follows sig`. The sender continues only if `id_r` is the device the user picked. The receiver dials only the address of the `id_i` that signed.
- **Intent:** 0 is a probe. 1 is a handover. The receiver then keeps the session for 30 seconds, for one handover. `eph_r` names that session, so it is also the nonce that stops a replay.
- **Card:** JSON with only the device name and kind. The reader cleans the name. A stranger never gets a profile picture (ADR 0017).
- **Handover body:** JSON with `wifi` (`ssid`, `password`, `wpa3Only`), `addr`, `name` and `kind`. The receiver requires exactly one private IPv4 address with a nonzero port after discarding public and relay addresses.
- **Answer:** the JSON string `joined`, `notJoined` or `busy`.

### Contacts, while hidden from strangers

With `off` a device doesn't advertise and answers everyone `refused`. With `contactsOnly` it answers so too, unless a Contact asks. The asker doesn't know whom it asks, so it says who it is in a way only its Contacts can read:

- **Marks:** `open` ends with one 16-byte mark for each of the asker's Contacts that isn't blocked. Random ones fill them up to a multiple of 8, at least 8, and they are sorted, so they don't tell how many Contacts there are.
- **A mark** is the first 16 bytes of keyed BLAKE3 over `asker's device key | eph_i | hint`, where `hint` is the one the asked device shows. Its key is BLAKE3 `derive_key` with context `"waft/peer-link/1 contact"` over the X25519 secret of the two device keys in Montgomery form.
- **The asked device** works out the mark each of its own Contacts would send, and answers if one is there. It takes each `eph_i` once per hint, so a recorded `open` can't find it again.
- **A handover** must come from a Contact too. A device that answers is shown only if it is a Contact, unless this one is open to everyone.

Issue #576 proposed a tag in the advertisement, made from the device's public key. We didn't use it, because the public key is no secret: mDNS shows it on every shared network, and everyone who was ever nearby has it. They could all follow the phone by its tag. A mark needs a private key of one of the two. It also needs no clock, and fits any number of Contacts where the hint has room for one tag.

The cost is that a device has to be asked before it is known, so each phone connects to every other Waft phone it hears, at most once in 30 seconds. A hint is required: where a system can't advertise one (iOS), Contacts are found only while open to everyone, until #252 finds another way to read it.

No code to compare: a send to a stranger in Nearby has none on a shared network either. The device key is proven, the name is only claimed, and the receiver's person is still asked. Pairing keeps its PAKE and six digits (ADR 0005).

## Consequences

- No new crates. The exchange uses the ones that sealed sends do (ADR 0012).
- Someone listening can tell that a phone nearby runs Waft, while it is visible, but not whose it is. Someone who asks gets its name. As on a shared network, a personal photo stays private until pairing.
- A stranger can make a visible phone show its system's question to join a Wi-Fi network. That question is the consent to join. The adapter must use an API that asks, or ask by itself.
- Someone who relays messages between two Contacts as they ask learns that those two know each other, but not who they are.
- Not yet possible over Bluetooth alone: pairing.
- The network's password is used for one link. The adapter should take a new one each time, as Android's local-only hotspot does.
