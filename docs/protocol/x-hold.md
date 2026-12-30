# `x-hold`: holding a sealed send for a peer that is offline

An experiment for [PeerDrop v2](https://github.com/Today20092/peerdrop/blob/main/docs/protocol/peerdrop-v2.md), as an app's own experiment (§11.7). It is written so that any app can build it from this page alone. Once it has a second app, it moves into PeerDrop's specification as an experiment.

Waft and the headless `waft-holder` use PeerDrop v2 for hand-off, copying, delivery and receipts. Each transfer starts with an `x-hold` message on the same persistent session as its offer. A holder and recipient can open a session without pairing. A headless holder accepts pairing only through its own invite link.

## Why

A peer can only send to a peer that is online. With `x-hold`, the sender encrypts the send for the recipient's devices and hands it to a third peer, the holder, such as an always-on computer. The holder offers it to the recipient when the recipient comes back, and tells the sender how it ended. The holder keeps and serves the bytes but can't read them, and can't pass them off as its own.

## The words

- **Sender**: the peer whose files they are.
- **Recipient**: the device the send is for, named by its PeerDrop peer id. `also` may name the recipient's other devices, which may collect it instead.
- **Holder**: a peer that keeps the send for the recipient.
- **Send id** (`id`) is the sender's ciphertext collection root, a 32-byte hash in lowercase hex. With `for`, the recipient's id, it names one held send. Each attempt on each leg gets a fresh PeerDrop `delivery_id`.

## Sealing

The sender seals the send before it leaves, so every peer that keeps or serves it sees only ciphertext.

- **Content key**: 32 random bytes per send. File `i` (counting from 0, in offer order) has the key HKDF-SHA256(ikm = content key, salt = empty, info = `"waft/seal/1 file"` ‖ `i` as 4 bytes big-endian).
- **Files**: ChaCha20-Poly1305 over fixed 64 KiB chunks of plaintext. Chunk `n` has the nonce `n` as 8 bytes big-endian, then one byte that is 1 for the last chunk and 0 otherwise, then 3 zero bytes. Each chunk grows by its 16-byte tag. An empty file is one empty last chunk. A chunk decrypts on its own, so a resumed or ranged fetch needs nothing before it.
- **Header**: the JSON object `{"sender", "root", "key", "files", "recipients"}`: the sender's peer id, the send id, the content key, each file's real path and plaintext size in order, and every recipient device's peer id. The sender signs `"waft/seal/1 header\0"` ‖ the header with its Ed25519 identity key.
- **Seal**: a random 32-byte header key encrypts the header and its signature with ChaCha20-Poly1305 (nonce: chunk 0, last), with the sender's public key ‖ an ephemeral X25519 public key as associated data. For each recipient, the X25519 exchange of the ephemeral key with the recipient's Ed25519 key in Montgomery form (as age does for ssh-ed25519) gives a shared secret; HKDF-SHA256(ikm = secret, salt = ephemeral key ‖ recipient's Montgomery key, info = `"waft/seal/1 wrap"`) encrypts the header key into that recipient's slot. An all-zero secret is refused.

A recipient opens a slot with its own key, checks the signature against `sender`, and refuses a header that doesn't name it among `recipients`. So a recipient can't pass the send on as the sender's, and the sender is proven by its signature, not by whoever served the bytes.

## The messages

Both `hello`s list each message they use, on a persistent session (§4.2). An answer of the same `type` with an empty body means taken; no answer refuses. Every field is untrusted data (§3.5).

### Handing a send to a holder: `x-hold`

From the sender, or from a holder copying a send to another holder:

```json
{
	"type": "x-hold",
	"delivery_id": "d-6f1c…",
	"id": "6f1c…",
	"for": "<recipient peer id>",
	"size": 1048832,
	"header": "<sealed header, base64>",
	"also": ["<peer id>"],
	"expires_at_ms": 1800000000000,
	"standby": false
}
```

The `header` is standard padded base64 of the UTF-8 JSON object `{"sender","eph","slots","body"}`. The peer id is a string, `eph` and `body` are arrays of bytes, and `slots` is an array of byte arrays. The encrypted body contains the header JSON followed by its 64-byte signature. The signed JSON can also include `plain`, the plaintext collection root, for recognizing a direct offer of the same files. An optional `push` gives an authorized holder (the sender's or recipient's own Waft holder, on a session that lists `x-waft-profile`) the recipient's wake id; it is omitted when absent, never sent to a contact's desktop or another app, and never sent when offering a held send to the recipient.

`expires_at_ms` is the absolute deadline in Unix milliseconds. The sender sets it once for the hand-off (Waft allows up to 30 days). Every holder passes the same deadline on when copying or offering the send. A holder may drop its own copy sooner under its local retention setting. It refuses an expired hand-off and caps an excessive deadline at its maximum hold period. Older peers omit or ignore the field. When absent, a holder sets the shared deadline to 30 days from receipt. Its own copy still expires sooner if configured that way. An existing record without a separate deadline keeps its saved expiry.

For an `x-hold` body longer than 60 KiB, send its JSON text in order as `x-hold` messages with `{"id":"<delivery_id>","data":"<piece>"}`. Wait for each answer, then send `{"parts":"<delivery_id>"}` as the body of `x-hold`. Waft sends at most 10 KiB per piece and accepts at most 384 KiB of reassembled JSON.

The holder checks who is asking. Only another holder in its own group can pass on a send sealed by someone else. An empty answer invites the offer. An answer of `{"kept":true}` means the holder already has this copy, for example after a lost confirmation.

The sender sends a normal `offer` with that `delivery_id`, its files named `0`, `1`, … in order. The holder rechecks consent, checks that every file has a known size and the sizes add up to `size`, and reserves room before accepting. A full holder declines with `storage_full`. The sender considers the hand-off complete only after the holder confirms every file. The holder keeps the numbered files and sealed header once PeerDrop has checked all the bytes. A failed attempt releases the reservation and discards its files.

`standby: true` marks a copy kept beside a direct offer that is still waiting for its answer: the holder doesn't offer it while the sender is online, until `x-hold-release`.

### Offering a held send: `x-hold`

The holder sends the same message with `"held": true` to the recipient, or to one of `also` while the recipient is away. The recipient checks the signature, send id, intended device and contact before answering. It refuses a header it can't open and answers `{"outdated":true}` for a header sealed before senders named the recipients.

A signed header can also carry `delivery` (the direct delivery id) and `standby` (the attempt id of the direct offer it backs up). Waft recognizes a saved delivery by sender and delivery id, and a refusal by sender and attempt id. An explicit retry can therefore ask again. Without a standby attempt, a refusal of a held send applies to its sealed root. Leaving a send for the intended device is a separate choice.

For a send to a person, My devices shares fingerprints of both saved deliveries and declined attempts. Once the answer reaches another device it closes any pending holder question there. For a send to individually selected devices, each target has its own answer. A device that learns of a save elsewhere can tell the holder to drop a duplicate, but cannot sign for the other device. When upgrading, a device can also match its own older decline to a standby whose signed header allows several recipients. It never uses this fallback for a single-device offer.

Waft treats a held offer up to seven days past its deadline as possible clock skew. Beyond that it answers `{"busy":true}` so the holder keeps the copy until its own deadline. Expiry never means the person declined.

Waft keeps an answer for 67 days from the time it answers, even if the offer lists a shorter deadline. One upgraded holder might know only its own local expiry. A different, older holder could keep its copy for 30 days and pass it on just before expiry for another 30 days. The remaining seven days allow for clock differences. Refusing another copy renews the 67 days from the latest refusal. A chain of older holders can restart the clock repeatedly without the recipient seeing an offer, so an unseen copy can outlive the record. Waft skips pruning while its clock is behind the last write. A forward jump beyond the retention period can still erase an answer before the clock is corrected.

The numbered offer follows. The recipient checks each encrypted size against its signed plaintext size and shows the real names under the signer's identity. Once accepted, it decrypts and authenticates each file as it arrives. A concurrent copy hears `busy`. A copy already received hears `delivery_conflict` and can collect the receipt again.

### `x-hold-cancel` and `x-hold-release`

From the sender to a holder: `{"id", "for"}`. A cancel drops the send and its files; an offer of it still waiting for its answer is taken back. A release lets a standby copy be offered. Each is answered once handled, also when nothing was held.

### `x-hold-copies`

Between the sender and its holders, when a send is kept twice: `{"id", "for", "copies": ["<holder peer id>"]}`. A holder learns which other holder keeps the send, so when one delivers it the other drops its copy. A sender learns of a copy one holder made on another.

### `x-hold-ended`

After a successful transfer or a duplicate, the holder asks for the receipt on the same session with `{"type":"x-hold-ended","delivery_id":"…"}`. The recipient answers with the end message below only once the files have arrived. If the answer is lost the holder can offer again. The holder forwards the end to the sender, and the recipient also queues it directly for the sender.

```json
{
	"type": "x-hold-ended",
	"id": "6f1c…",
	"for": "<recipient peer id>",
	"outcome": "delivered",
	"receipt": { "by": "<peer id>", "sig": "<128 hex digits>" }
}
```

- `outcome` is `delivered`, `declined`, `expired`, `removed` (the holder dropped it, or its sender or recipient) or `outdated` (the recipient can't open a header sealed without `recipients`).
- `no_answer: true`, beside `declined`, says that nobody answered the offer in time, and no person said no. The holder drops the send, since another offer would ask the person again. A sender that doesn't read the field shows a decline.
- `receipt`, with `delivered`, is the recipient's word: `by`, the device that has it, signs `"waft/receipt/1\0"` ‖ `id` ‖ `"\0"` ‖ `for` with its Ed25519 key. A holder only passes it on. The sender closes a delivered send only on a receipt that checks out and whose `by` is one of the recipient's devices, whoever passes it on. A receipt that doesn't read is no receipt.

The sender answers once it has the end. A holder that gets no answer tells it again later.

## What a holder does

- It holds only for peers it knows and chose to hold for, unless its owner volunteers to hold for strangers, and only up to the room it set aside. A full holder refuses new sends; it never drops one it holds to make room.
- One contact's sends, from all their devices together, take at most half of that room and half of the number of sends it keeps. More is refused as full.
- A volunteer gives strangers room of their own, which never takes from the room for peers it knows. It refuses while it is off, paused, outside its hours or told to refuse that peer, and declines the offer with `storage_full` when any limit on space, size, data or people would be passed. It checks every limit before it accepts a byte. It keeps the only copy: it ignores a stranger's `x-hold-copies` and `push`.
- It stops offering and copying a send at its local expiry or the shared deadline, whichever comes first, and reports `expired`.
- It never learns file names or contents: it keeps the header and the ciphertext as they came.

## What a sender does

- It sends `x-hold-cancel` also to a holder whose answer to a hand-off never came, as that holder may have kept the copy.
- It stops waiting for a holder 31 days after the hand-off, past the longest time a holder keeps a send, and offers the send again.

A peer without `x-hold` sends only while the recipient is online, as before.
