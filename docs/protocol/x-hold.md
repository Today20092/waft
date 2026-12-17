# `x-hold`: holding a sealed send for a peer that is offline

An experiment for [PeerDrop v2](https://github.com/Today20092/peerdrop/blob/main/docs/protocol/peerdrop-v2.md), as an app's own experiment (§11.7). It is written so that any app can build it from this page alone. Once it has a second app, it moves into PeerDrop's specification as an experiment.

**Where Waft is.** From #647, Waft sends and takes the four messages that follow a hand-off (`x-hold-cancel`, `x-hold-release`, `x-hold-copies` and `x-hold-ended`) on a persistent session that lists them. The hand-off itself and the held offer still use Waft's own protocol, `waft/control/1`, until the rest of #647 moves them; their messages below are the design they move to, and may still change.

## Why

A peer can only send to a peer that is online. With `x-hold`, the sender encrypts the send for the recipient's devices and hands it to a third peer, the holder, such as an always-on computer. The holder offers it to the recipient when the recipient comes back, and tells the sender how it ended. The holder keeps and serves the bytes but can't read them, and can't pass them off as its own.

## The words

- **Sender**: the peer whose files they are.
- **Recipient**: the device the send is for, named by its PeerDrop peer id. `also` may name the recipient's other devices, which may collect it instead.
- **Holder**: a peer that keeps the send for the recipient.
- **Send id** (`id`): a string that names the send, at most 128 ASCII letters, digits and `-`. The sender chooses it. With `for`, the recipient's id, it names one held send.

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
	"standby": false
}
```

The holder answers once it has room and wants to keep it for this sender. The sender then sends the ciphertext as a normal `offer` with that `delivery_id`, its items named `0`, `1`, … in file order. The holder takes that offer without asking, checks that its sizes add up to `size`, and keeps the files. PeerDrop's hash checks cover the bytes, so the holder needs no store of its own beyond the files.

`standby: true` marks a copy kept beside a direct offer that is still waiting for its answer: the holder doesn't offer it while the sender is online, until `x-hold-release`.

### Offering a held send: `x-hold`

From the holder to the recipient (or to one of `also`, while the recipient is away), before the `offer` of the ciphertext, the same message with `"held": true`. The recipient opens the header, shows the files under their real names as from `sender`, and, once the person says yes, decrypts each item as it arrives. A header the recipient can't open is a `decline`.

### `x-hold-cancel` and `x-hold-release`

From the sender to a holder: `{"id", "for"}`. A cancel drops the send and its files; an offer of it still waiting for its answer is taken back. A release lets a standby copy be offered. Each is answered once handled, also when nothing was held.

### `x-hold-copies`

Between the sender and its holders, when a send is kept twice: `{"id", "for", "copies": ["<holder peer id>"]}`. A holder learns which other holder keeps the send, so when one delivers it the other drops its copy. A sender learns of a copy one holder made on another.

### `x-hold-ended`

From a holder to the sender, and from the recipient to the sender, once the send ended:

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
- `receipt`, with `delivered`, is the recipient's word: `by`, the device that has it, signs `"waft/receipt/1\0"` ‖ `id` ‖ `"\0"` ‖ `for` with its Ed25519 key. A holder only passes it on. The sender closes a delivered send only on a receipt that checks out and whose `by` is one of the recipient's devices, whoever passes it on. A receipt that doesn't read is no receipt.

The sender answers once it has the end. A holder that gets no answer tells it again later.

## What a holder does

- It holds only for peers it knows and chose to hold for, and only up to the room it set aside. A full holder refuses new sends; it never drops one it holds to make room.
- It drops a send after the days it keeps them, and says `expired`.
- It never learns file names or contents: it keeps the header and the ciphertext as they came.

A peer without `x-hold` sends only while the recipient is online, as before.
