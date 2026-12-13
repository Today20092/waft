# 0025: Phones with no shared network meet over Bluetooth and send over Wi-Fi

Status: accepted (2026-12-13). Issue #573, part of #572.

## Context

Two phones with no network in common can already send: one hosts an Offline network and the other scans its QR code. The QR code carries two things: that the other phone is here, and how to join its Wi-Fi. Bluetooth LE can carry both, with no code to scan. It is too slow for files, so those still go over Wi-Fi (`docs/research/offline-phone-transfer.md`, §2.2 and §4).

Anyone within about 30 m can hear Bluetooth, answer on it, and replay what they heard. The Wi-Fi password must reach only the phone the user picked.

## Decision

### The seam

`PeerLink` (`crates/waft-core/src/peer_link.rs`) is a phone's radios: advertise and scan, carry one request and its answer, host or join a Wi-Fi network. The platform supplies it through `Platform::peer_link`; the default is none. Android is its first real adapter (#574 for Bluetooth, #575 for Wi-Fi) and iOS its second (#252). Until then only tests have one, in memory, and no shipped app uses it.

The adapter decides nothing. The core decides who is asked and answered, encrypts, lists devices, and says when Wi-Fi goes up and down. So both phones' systems share one set of rules, tested without a radio.

### A send, step by step

1. Both phones advertise and scan, only while Discoverability is `everyone`.
2. Each asks the devices it hears who they are (a _probe_) and lists those that answer in Nearby. A device found by mDNS too is listed once, by its device key, and the network wins while it is there.
3. The user sends to a device that only Bluetooth reaches. The sender hosts a Wi-Fi network.
4. The sender opens a session with the receiver, checks that it is the device the user picked, and hands over the network's name, its password, and the sender's own address there.
5. The receiver joins. Its system may ask its person first. It answers that it joined and opens a PeerDrop v2 session to the sender over iroh. It sends an `x-waft-profile` message with `peerLink` set to the lowercase hex of this handover’s `eph_r`. The sender accepts it only on a connection from the expected device for this handover, and answers with an empty body. A simultaneous discovery probe or presence connection cannot take its place.
6. The normal offer runs on that connection: the receiver's person is asked, and files go as on any network.
7. However the send ends, the sender closes the connection and stops the network half a second later. The receiver leaves when the connection closes, or after a minute with no transfer.

A phone has one such link at a time. A second send waits for the first. A phone asked to join while it is hosting or joined answers "busy".

### Bluetooth format

This uses only what both Android and iOS (CoreBluetooth) allow.

| What    | UUID                                   | Notes                                      |
| ------- | -------------------------------------- | ------------------------------------------ |
| Service | `30f2605b-7c40-4055-892a-fc89d3c80bff` | In the primary advertisement, to filter by |
| Request | `fee487a8-3e01-496d-a38c-b14fb11ed6c0` | Write with response                        |
| Answer  | `f534f067-b50c-4be3-ab4e-790eec9b8442` | Indicate, after the caller subscribes      |

- **Advertisement:** the service UUID and nothing else. An iPhone can't add data of its own.
- **Scan response, optional:** service data under the same UUID with an 8-byte hint. It is random, and new each time Waft becomes visible or the profile changes. It only says "ask again": anyone can copy it, so it never says who a device is. It must not be derived from the device key; #576 defines the one that Contacts recognise. The system's Bluetooth name is never changed.
- **Frames:** a message is cut to fit the connection (MTU less 3 bytes, at most 512). Each frame starts with a call number, which the caller picks and the answer repeats, and a flags byte: 1 for the first frame, 2 for the last (3 for both). The first frame then has the message's length as 4 bytes, big-endian. GATT keeps frames in order.
- **Limits:** a message is at most 24 KiB. A longer one, a frame out of place, or a disconnect ends the call. One request, one answer; the answer to a handover may take 90 seconds, as a person may be asked.

### Encrypted exchange

Numbers are single bytes. `|` joins. `seal` is ChaCha20-Poly1305.

```text
open      1 | 1 | intent | eph_i                       sender, or whoever probes
opened    1 | 2 | eph_r | seal(id_r | sig_r | card)
handover  1 | 3 | eph_r | seal(id_i | sig_i | body)
answer    1 | 4 | seal(answer)
refused   1 | 0
```

- **Keys:** `eph_i` and `eph_r` are new X25519 keys for each exchange. Each sealed part has its own key: HKDF-SHA256 of the shared secret, with salt `eph_i | eph_r` and info `"waft/peer-link/1 " | part`, where `part` is the message's second byte. Each key seals once, so the nonce is zero. An all-zero shared secret is refused.
- **Bound to everything before it:** a sealed part's associated data is every byte of the exchange sent so far, its own clear bytes included.
- **Who it is:** `id` is the device key, and `sig` its Ed25519 signature over `"waft/peer-link/1 signed\0" | part | eph_i | eph_r | (id_r, in a handover) | what follows sig`. The sender continues only if `id_r` is the device the user picked. The receiver dials only the address of the `id_i` that signed.
- **Intent:** 0 is a probe, and the card comes with a thumbnail. 1 is a handover: no thumbnail, and the receiver keeps the session for 30 seconds, for one handover. `eph_r` names that session, so it is also the nonce that stops a replay.
- **Card:** the length of its JSON (2 bytes, big-endian), the JSON (`name`, `kind`, `photoType`), then the thumbnail's bytes, at most 16 KiB. The reader cleans the name and drops anything that isn't a PNG, JPEG or WebP.
- **Handover body:** JSON with `wifi` (`ssid`, `password`, `wpa3Only`), `addr`, `name` and `kind`. The receiver keeps only private IP addresses from `addr`, so a stranger can't make it dial the internet.
- **Answer:** the JSON string `joined`, `notJoined` or `busy`.

A device that hides (`contactsOnly` or `off`) doesn't advertise and answers `refused`.

No code to compare: a send to a stranger in Nearby has none on a shared network either. The device key is proven, the name is only claimed, and the receiver's person is still asked. Pairing keeps its PAKE and six digits (ADR 0005).

## Consequences

- No new crates. The exchange uses the ones that sealed sends do (ADR 0012).
- Someone listening can tell that a phone nearby runs Waft, while it is visible, but not whose it is. Someone who asks gets its name. As on a shared network, a personal photo stays private until pairing.
- A stranger can make a visible phone show its system's question to join a Wi-Fi network. That question is the consent to join. The adapter must use an API that asks, or ask by itself.
- Not yet possible over Bluetooth alone: pairing, finding Contacts (#576), and a thumbnail of a photo over 16 KiB (#574), which shows as initials until then.
- The network's password is used for one link. The adapter should take a new one each time, as Android's local-only hotspot does.
