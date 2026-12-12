# PeerDrop v1 — Open Peer-to-Peer File Transfer Protocol (Draft)

- **Status:** Draft (`0.1-draft`)
- **Wire ALPN (iroh binding):** `/peerdrop/0` during prototyping; `/peerdrop/1` on v1 freeze
- **Licence:** This specification and its conformance fixtures are dedicated to the public domain under **CC0-1.0**, and are also dual-licensed under **MIT OR Apache-2.0** at your option. Anyone may freely implement, extend, embed, or republish this specification in open-source or commercial software without restriction or attribution.

---

## 1. Overview

PeerDrop is a minimal, serverless, end-to-end encrypted protocol for transferring files, directories, and short text snippets directly between devices — on a local network or across the internet, from native apps, CLIs, embedded tools, or web browsers.

### Design goals

- **Zero required central servers:** No accounts, no vendor signaling server, no domain lock-in.
- **Trivial to implement:** A send-only client (CLI, editor plugin, script, AI agent, browser page) needs only a small JSON control handshake and raw binary data streams — no content-addressed blob store and no schema compiler.
- **LAN and internet under one protocol:** Works seamlessly via local mDNS discovery and across NATs via shareable serverless URIs/QRs.
- **Single-pass streaming:** Multi-gigabyte files, live pipes, and browser `File` streams transfer in one pass without buffering whole files in memory or hashing twice upfront.
- **Safe by default across the internet:** Unsolicited offers are accepted on LAN only when discoverable; internet transfers require an explicit capability token, paired key, or open receive session.
- **Transport-layered:** Layer 1 defines a transport-agnostic stream protocol. Layer 2 defines the normative **iroh v1** binding (used by Waft and the reference crate), while allowing other ecosystems (such as Tailcat, raw TLS/TCP, or WebRTC) to write their own Layer 2 transport binding over the exact same wire messages.

### Explicit non-goals

PeerDrop is a **transfer** protocol, not a sync or social platform. The following are intentionally excluded from PeerDrop:

- Continuous two-way folder synchronization (use Syncthing or app-specific protocols)
- Store-and-forward / offline holding relays (app-specific, e.g. Waft's `waft/control/1`)
- Contact-list or device-group replication
- Vendor web domains baked into the protocol (apps may wrap `peerdrop://` URIs in their own HTTPS links outside the spec)

---

## 2. Conformance

### 2.1 Baseline

Every implementation MUST support the baseline. Two peers that share a transport binding and implement only the baseline can always exchange files.

| Area      | Baseline requirement                                                                   |
| --------- | -------------------------------------------------------------------------------------- |
| Transport | An encrypted stream transport that authenticates both peers (§3)                       |
| Framing   | Control message framing, size limits and unknown-field rules (§3.1)                    |
| Version   | The `protocol` check (§2.3)                                                            |
| Greeting  | Acceptors answer `hello`; initiators send it only when they need it (§2.3)             |
| Transfer  | `offer`, `accept` (including selective accept), `decline`, `cancel`, `complete` (§3.2) |
| Items     | `file` and `dir` metadata and path rules (§3.2, §3.5)                                  |
| Data      | Data streams from `offset = 0`, each ending in a whole-file BLAKE3 digest (§3.3)       |

A peer that only sends implements the sender's side of each row, and a peer that only receives implements the receiver's side.

### 2.2 Optional Features

Each optional feature has a capability string. A peer advertises in `capabilities` only what it implements, and the other peer uses a feature only after seeing its string.

| Capability     | Adds                                                  | If the other peer does not advertise it                                                         |
| -------------- | ----------------------------------------------------- | ----------------------------------------------------------------------------------------------- |
| `"resume"`     | The file sender can continue a file from `offset > 0` | The receiver requests every file from `offset = 0`                                              |
| `"fetch"`      | The acceptor answers `fetch` (pull)                   | The initiator does not send `fetch`. It tells the user that the share cannot be opened          |
| `"token"`      | The acceptor checks capability tokens (§3.4)          | The initiator omits `auth`. The acceptor's policy for unknown peers applies (§3.5)              |
| `"text"`       | The receiver takes inline `text` items                | The sender MAY still offer one. The receiver leaves it out of `accept`, so it counts as skipped |
| `"pake-pair"`  | Pairing (§5.1)                                        | Pairing is not offered                                                                          |
| `"short-code"` | Short codes (§5.2)                                    | The user needs a URI or QR code                                                                 |

LAN discovery (`probe` and the binding's advertisement) is also optional. A peer without it is reached through a URI.

### 2.3 Version and Capability Negotiation

- **Version:** The transport binding selects the major version before any message is sent (in the iroh binding, the ALPN). `protocol` repeats it: `1` for this version, `0` while this document is a draft. A peer that receives any other value MUST answer `decline` with `"unsupported"`, or close the connection if the message has no `decline` reply.
- **With a greeting:** The initiator sends `hello` first and waits for the acceptor's `hello`. The two `capabilities` lists then apply until the connection closes.
- **Without a greeting:** An initiator MAY send `offer` as its first message to save a round trip. Only the baseline then applies, with one exception: the `text` rule in §2.2. The initiator MUST NOT send `auth` or `fetch`, and the receiver MUST NOT request `offset > 0`.
- **A feature that was not negotiated:** A peer MUST NOT send a message type or field that belongs to a capability the other peer has not advertised. A peer that receives an unknown message type MUST close the connection.
- **Unknown item kinds:** A receiver MUST leave items with an unknown `kind` out of `accept`. If no item is left, it answers `decline` with `"unsupported"`.

### 2.4 Common Profiles

1. **Send-only client** (script, editor plugin): dials a receiver and sends `offer`. Needs no listener, no discovery and no persistent storage. Sends `hello` first if it holds a token.
2. **Pull-only client** (browser receiver): dials a sender's pull URI, sends `hello`, then `fetch`, and receives the files. Needs no listener.
3. **Full peer**: accepts connections, sends and receives, and implements `resume`, `fetch`, `token`, `text` and LAN discovery.

---

## 3. Layer 1 — Transport-Agnostic Wire Protocol

Layer 1 assumes only a **reliable, ordered, end-to-end encrypted, peer-authenticated stream transport** that exposes:

- Each peer's authenticated cryptographic identity (`peer_id`, opaque UTF-8 string defined by Layer 2; e.g. Ed25519 `EndpointId` in iroh).
- One **bidirectional control stream** opened by the connection initiator.
- Zero or more **unidirectional data streams** opened by whichever peer sends file bytes.

Layer 1 messages MUST NOT embed transport-specific addresses (such as IP sockets, relay URLs, or `iroh-blobs` hashes) inside core transfer payloads.

### 3.1 Control Stream Framing

Every message on the control stream is framed as:

```text
+-----------------------------------+------------------------------------+
| length: u32 (big-endian, 4 bytes) | payload: UTF-8 JSON (length bytes) |
+-----------------------------------+------------------------------------+
```

**Mandatory limits and forward compatibility:**

- `MAX_CONTROL_MESSAGE`: **65,536 bytes** (64 KiB) for all v1 core messages, except an inline `text` item where a single `Offer` MAY be up to **262,144 bytes** (256 KiB). Receivers MUST reject frames exceeding the limit before allocating the full buffer (e.g. read in 16 KiB steps).
- **Timeouts:** Initiator MUST send the first control message promptly after opening the stream (recommended: 15–30 s). Waiting for human accept/decline uses a longer prompt timeout (recommended: 5 minutes).
- **Unknown fields:** Parsers MUST ignore unrecognized JSON object fields.
- **Unknown capabilities:** Peers MUST ignore capability strings they do not recognize.
- **String encoding:** All JSON keys use `snake_case`. Every control message is a JSON object with a `"type"` discriminator field.

### 3.2 Control Messages

#### Discovery Probe (`probe` → `profile` | `refused`)

Used on LAN (or authorized checks) to fetch display metadata without starting a transfer:

```json
{ "type": "probe" }
```

If discoverable, the receiver responds and closes the stream:

```json
{
	"type": "profile",
	"protocol": 1,
	"app": "Waft",
	"device_name": "Alex's Laptop",
	"device_kind": "desktop",
	"capabilities": [
		"text",
		"resume",
		"fetch",
		"token",
		"pake-pair",
		"short-code"
	]
}
```

If private or refusing discovery, the receiver responds with:

```json
{ "type": "refused", "reason": "not_discoverable" }
```

`device_kind` is one of `"desktop"`, `"phone"`, `"tablet"`, `"web"`, `"cli"`, `"service"`, or `"other"`. Unknown values MUST map to `"other"`.

#### Session Greeting (`hello` → `hello`)

Opens a session that needs optional features or a token (§2.3). The initiator sends:

```json
{
	"type": "hello",
	"protocol": 1,
	"app": "peerdrop-cli",
	"device_name": "build-box",
	"device_kind": "cli",
	"capabilities": ["text", "resume"]
}
```

The acceptor replies:

```json
{
	"type": "hello",
	"protocol": 1,
	"capabilities": ["text", "resume", "fetch", "token"],
	"challenge": "5f1c...64-hex-chars..."
}
```

- `challenge`: 32 new cryptographically random bytes as 64 lowercase hex characters. REQUIRED when the acceptor advertises `"token"`. §3.4 says how it is used.
- The acceptor's `hello` reaches peers that have proved nothing yet. It MUST NOT include `app`, `device_name` or `device_kind` unless the acceptor would also answer that peer's `probe` with `profile`.

#### Push Transfer (`offer` → `accept` | `decline`)

Initiator offers one or more files, directories, or text snippets:

```json
{
	"type": "offer",
	"protocol": 1,
	"transfer_id": "0194f1c2-8a7b-7e10-9c3d-123456789abc",
	"sender": {
		"app": "peerdrop-cli",
		"device_name": "build-box",
		"device_kind": "cli"
	},
	"auth": {
		"token_id": "9f86d081884c7d65",
		"mac": "3b2a...64-hex-chars..."
	},
	"items": [
		{
			"id": "1",
			"kind": "file",
			"path": "release/app-v1.zip",
			"size": 52428800,
			"mime": "application/zip",
			"modified_ms": 1797080000000,
			"blake3": null
		},
		{
			"id": "2",
			"kind": "dir",
			"path": "release/empty-folder"
		},
		{
			"id": "3",
			"kind": "text",
			"text": "https://example.org/notes",
			"mime": "text/plain"
		}
	]
}
```

Field rules:

- `transfer_id`: Unique opaque string per transfer (1–64 ASCII alphanumeric, `-`, or `_` chars; UUIDv7 or random hex recommended).
- `sender`: Optional display metadata for UI prompts. **Never trusted as cryptographic identity**; implementations MUST sanitize control characters and cap length (e.g. 64 graphemes).
- `auth`: Optional capability token proof (§3.4). Valid only after `hello`.
- `items`: Non-empty array (max `10,000` items). Each item has a unique `id` within the transfer (1–64 ASCII chars):
  - `kind: "file"`: `path` is a relative POSIX path separated by `/` (§3.5). `size` is an optional `u64` (`null`/omitted for live streams or unknown-length pipes). `blake3` is an optional 64-char lowercase hex BLAKE3 digest of the full file, for senders that already know it. Every data stream ends in the same digest (§3.3), so senders that stream in one pass omit it or send `null`.
  - `kind: "dir"`: Declares an empty directory so directory structure survives transfer. Non-empty directories are implied by file `path`s.
  - `kind: "text"`: Inline UTF-8 text payload (up to 64 KiB). No data stream is opened for inline text items; accepting the offer delivers them immediately.

**Receiver replies `accept`:**

```json
{
	"type": "accept",
	"transfer_id": "0194f1c2-8a7b-7e10-9c3d-123456789abc",
	"items": [
		{
			"id": "1",
			"offset": 1048576,
			"prefix_blake3": "a1b2...64-hex-chars..."
		},
		{ "id": "2" },
		{ "id": "3" }
	]
}
```

- **Selective accept:** Only item IDs listed in `accept.items` are transferred; omitted items are skipped cleanly.
- **Byte-offset resume** (only if the file sender advertised `"resume"`): The receiver asks to continue a partial file by sending `offset > 0` and `prefix_blake3`, the BLAKE3 digest of **all** of the first `offset` bytes (byte `0` up to, but not including, byte `offset`).
  - The receiver MUST compute `prefix_blake3` by reading the partial file back from storage. A digest saved earlier does not show damage that happened since.
  - The receiver MUST NOT offer a partial file that came from a different `peer_id`. The digest would tell this sender about another peer's file.
  - `offset` MUST NOT be greater than `size`. It MAY equal `size` when every byte arrived but the final check did not.
  - The sender hashes the first `offset` bytes of its source and compares. If the digests match, it streams from `offset`. If they differ, it MUST stream from `offset = 0`, and the receiver discards its partial file.
  - Hashing a large prefix takes time on both sides. A peer MUST NOT treat this silence as a failure while the transport still reports the connection as alive.
- **Files of unknown length:** An item without `size` cannot resume. The receiver MUST omit `offset` (or send `0`), and the sender MUST stream from `0`.

**Or receiver replies `decline`:**

```json
{
	"type": "decline",
	"transfer_id": "0194f1c2-8a7b-7e10-9c3d-123456789abc",
	"reason": "user_declined"
}
```

`transfer_id` is omitted when declining a `fetch` or a `hello`, which have none.

Standard `reason` codes: `"user_declined"`, `"unauthorized"`, `"token_invalid"`, `"token_expired"`, `"busy"`, `"too_large"`, `"unsupported"`, `"internal"`.

#### Pull Transfer (`fetch` → `offer` → `accept` → Data Streams → `complete`)

Used when the **receiver** initiates the connection — such as opening a share URI in a browser tab or CLI without running a listener:

1. Receiver connects outbound, exchanges `hello` and checks that the sender advertised `"fetch"`. It then sends:

   ```json
   {
     "type": "fetch",
     "protocol": 1,
     "auth": {
       "token_id": "9f86d081884c7d65",
       "mac": "3b2a...64-hex-chars..."
     }
   }
   ```
2. Sender verifies `auth` against a **pull** token (§3.4), or matches an open share session, and replies with a normal `offer` (or `decline` with `"token_invalid"` / `"token_expired"`).
3. Receiver replies with `accept` (optionally choosing specific items or resume offsets).
4. Sender opens unidirectional data streams on the **same connection** and streams the accepted items, followed by `complete` from the receiver.

#### Progress, Cancellation, and Completion

While data streams are active, the control stream stays open:

- **Advisory progress** (receiver → sender, optional, rate-limited e.g. ≤ 4 Hz):

  ```json
  { "type": "progress", "transfer_id": "...", "bytes_done": 12582912 }
  ```
- **Cancel** (either side at any time):

  ```json
  { "type": "cancel", "transfer_id": "...", "reason": "user_cancelled" }
  ```

  Both sides SHOULD reset/stop active data streams for that `transfer_id`.
- **Complete** (receiver → sender once every accepted item has been received, verified, and flushed to its destination):

  ```json
  {
    "type": "complete",
    "transfer_id": "...",
    "items": [
      { "id": "1", "status": "ok" },
      { "id": "2", "status": "ok" },
      { "id": "3", "status": "ok" }
    ]
  }
  ```

  Per-item `status` is `"ok"`, `"hash_mismatch"`, `"io_error"`, or `"skipped"`. The sender MUST NOT report a transfer complete until it receives `complete` (prevents declaring success while bytes are still in QUIC buffers or failed integrity verification).

### 3.3 Data Stream Framing

Each accepted `file` item is sent on its own **unidirectional data stream** (parallelism up to 4 concurrent streams is recommended; receivers MUST support at least 1 and MAY bound concurrency via transport stream limits).

Binary header at the start of every data stream:

```text
+-----------------+------------+--------------------+------------------+
| magic: 4 bytes  | flags: u8  | tid_len: u16 (BE)  | transfer_id ...  |
+-----------------+------------+--------------------+------------------+
| iid_len: u16    | item_id ...| offset: u64 (BE)   | body_len: u64    |
+-----------------+------------+--------------------+------------------+
| raw file bytes ...                                | trailer: 32 B    |
+---------------------------------------------------+------------------+
```

Field definitions:

- `magic`: ASCII `"PDD1"` (`0x50 0x44 0x44 0x31`, PeerDrop Data v1).
- `flags`: Reserved (`u8`). Senders MUST send `0`. Receivers MUST reject any other value.
- `tid_len` + `transfer_id`: UTF-8 bytes matching the accepted `transfer_id`.
- `iid_len` + `item_id`: UTF-8 bytes matching an accepted file item's `id`.
- `offset`: Big-endian `u64` byte offset where this stream begins (`0` for a fresh file or when resuming was rejected due to a changed source file; otherwise matches `accept.items[i].offset`).
- `body_len`: Big-endian `u64` exact byte length of the raw file slice being sent (`size - offset`; REQUIRED when the offer gave `size`), OR `0xFFFF_FFFF_FFFF_FFFF` (`u64::MAX`) when streaming an unknown-length source (e.g. `stdin` pipe).
- **Raw file bytes:** Streamed immediately after the header with zero chunk framing overhead.
- **Trailer:** The raw 32-byte BLAKE3 digest of the **whole file**, from byte `0` to the last byte, sent right after the file bytes and before stream `FIN`. It covers the whole file even when `offset > 0`.
  - The sender feeds one hasher with the bytes it reads, in order. For a resumed file, the hasher that checked `prefix_blake3` continues with the bytes being sent. No part of the file is read twice, so pipes and browser `File.stream()` sources work.
  - When `body_len == u64::MAX`, the receiver holds back the last 32 bytes it has read until stream `FIN`. Those bytes are the trailer.

**Receiver verification:**

1. The receiver computes the BLAKE3 digest of the whole reconstructed file. For a resumed file, it continues the hasher that produced `prefix_blake3`.
2. The digest MUST equal the trailer, and also the offer's `blake3` when one was given. The stream MUST end with `FIN` directly after the trailer, and a known `body_len` MUST match the bytes received.
3. Only then may the receiver give the file its final name or report `"ok"`. Until then, the file keeps a temporary name.
4. On a digest mismatch, the receiver MUST delete the partial file and report `"hash_mismatch"`. A later attempt starts from `offset = 0`.
5. A receiver that cannot hold the file back, such as a browser piping into a download, MUST make the download fail on a mismatch instead of letting it finish.

A stream that is reset, or that ends early, is not a mismatch. The receiver MAY keep those bytes as a partial file for a later resume if the item has a `size`. A sender whose source file can no longer be read, or no longer has the offered `size`, MUST reset the stream.

### 3.4 Capability Tokens (`"token"`)

A capability token gives CLIs, scripts, embedded apps or browser sessions limited access that can be revoked, with no pairing step. The **issuer** creates the token and accepts connections. The **holder** connects and proves that it has the token.

**One token, one grant.** The issuer fixes the grant when it creates the token:

| Grant  | Operation it allows | Target                                          |
| ------ | ------------------- | ----------------------------------------------- |
| `push` | `offer`             | One destination folder, or the issuer's default |
| `pull` | `fetch`             | One share                                       |

- A token MUST NOT carry both grants. A token that lets someone send into a folder never lets them read from it.
- The grant and its target MUST NOT change after the token is issued. A different target needs a new token.
- The issuer reads the grant, target and limits from its own record, never from the holder's message. If a `push` path resolves outside the target folder, the issuer MUST refuse that item (§3.5).

**Secret and ID:**

- **Secret:** 32 cryptographically random bytes, written as unpadded base64url with the prefix `pdt_` (47 characters).
- **`token_id`:** The first 8 bytes of `BLAKE3("peerdrop/token-id/v1\0" || token_secret_bytes)`, as 16 lowercase hex characters. It lets the issuer find the record. It proves nothing on its own.
- The issuer needs the secret to check a proof, so it MUST store it as it would store a password or private key.

**Proof (`mac`).** The secret is never sent. The holder proves that it has it for this session only:

```text
mac = BLAKE3_keyed(
  key = token_secret_bytes,
  msg = "peerdrop/auth/v1\0"
        || lp(challenge)          32 raw bytes from the issuer's hello
        || lp(issuer_peer_id)     UTF-8, as authenticated by the transport
        || lp(holder_peer_id)     UTF-8, as authenticated by the transport
        || lp(operation)          "offer" or "fetch"
)

lp(x) = length of x in bytes as u16 big-endian || x
```

The result is written as 64 lowercase hex characters. The key is unique to one token, so the proof also covers that token's grant and target.

**Challenge rules:**

- The issuer creates a new `challenge` for every `hello` it answers, and keeps it only for that control stream.
- One challenge is good for one proof. The issuer MUST discard it when the first message with `auth` arrives, whether or not the proof is correct.
- A holder that needs another proof sends `hello` again on the same control stream and uses the new challenge.
- The challenge is an ordinary message field, so it works the same way on every transport binding.

**Checking a proof.** The issuer MUST take these steps in order:

1. If this control stream has no unused challenge, decline with `"token_invalid"`.
2. Discard the challenge. Find the record for `token_id`. If there is none, decline with `"token_invalid"`.
3. Compute `mac` using the received message's own type as `operation`, and compare in constant time. If it differs, decline with `"token_invalid"`.
4. If the grant does not allow this operation, decline with `"token_invalid"`.
5. If the token has expired, decline with `"token_expired"`.
6. Apply the token's policy.

Unknown, revoked and wrong-operation tokens all get the same answer, so a peer cannot learn which tokens exist.

**Limits the issuer can set:**

- `policy`: `"ask"` (still prompts the user, even over the internet) or `"auto_accept"` (accepts without a prompt). It applies to both grants.
- Optional `expires_at`, `max_uses` (for example `1` for a one-time link) and a `label` for people.
- **Revoking:** The issuer deletes the record. Every later proof fails. The issuer SHOULD also cancel transfers that the token started and that are still running.
- **Expiry** is checked when a proof arrives. A transfer that was already accepted MAY finish. Continuing it on a new connection needs a new proof, so it fails after expiry.

When a use counts towards `max_uses` is still open (§7).

### 3.5 Security, Path Sanitization, and Abuse Protection

1. **Default WAN vs. LAN policy:**
   - **LAN (local subnet / mDNS-verified peer):** Receivers in `everyone` discoverability mode accept `probe` and `offer` from unknown peers and prompt the user. Receivers in `contacts_only` or `off` refuse unknown peers.
   - **Internet (WAN / relayed / non-LAN):** Receivers MUST refuse unsolicited `offer` messages from unknown peers by default (`decline` with `"unauthorized"`, or silently close) unless the sender holds a valid **Capability Token**, is an already **paired peer** (§5.1), or targets an explicitly open receive session.
2. **Path sanitization:** Receivers MUST reject or sanitize any `item.path` that:
   - Is empty, exceeds 1,024 UTF-8 bytes, or contains NUL or ASCII control characters (`0x00..=0x1F`, `0x7F`)
   - Starts with `/` or `\`, contains `\` as a path separator, or contains a drive prefix (e.g. `C:`)
   - Contains `.` or `..` path segments
   - Collides case-insensitively with another item in the same transfer or an existing destination file (follow the host's conflict policy, e.g. prompt keep-both / replace, never silently overwrite).
3. **Resource caps:** Enforce per-peer connection rate limits, `MAX_CONTROL_MESSAGE`, max `10,000` items per offer, and free-disk-space checks before accepting.

---

## 4. Layer 2 — iroh v1 Transport Binding (Normative)

The **iroh v1 binding** is the primary transport binding for PeerDrop (used by Waft and the reference Rust/WASM crate).

### 4.1 Transport Mapping

- **Peer identity (`peer_id`):** Lowercase string encoding of `iroh::EndpointId` (32-byte Ed25519 public key).
- **ALPN:**
  - Prototyping / draft implementations: `b"/peerdrop/0"`
  - Frozen v1.0 release: `b"/peerdrop/1"`
  - Breaking wire revisions bump the integer suffix (`b"/peerdrop/2"`).
- **Streams:**
  - Initiator opens one QUIC bidirectional stream (`conn.open_bi()`) for the Layer 1 control stream.
  - File sender opens QUIC unidirectional streams (`conn.open_uni()`) for Layer 1 data streams on the **same QUIC connection** — regardless of whether the transfer started via `offer` (push) or `fetch` (pull).
- **No `iroh-blobs` required:** Implementations depend only on `iroh` (not `iroh-blobs`).

### 4.2 Privacy-Preserving LAN Discovery (mDNS)

Full peers operating in discoverable LAN mode advertise and browse using DNS-SD / mDNS (compatible with `iroh-mdns-address-lookup`, Apple Bonjour, Android `NsdManager`, and Linux Avahi):

- **Service type:** `_peerdrop._udp.local.`
- **TXT records (minimal, privacy-preserving):**
  - `v=1` — PeerDrop major version (`0` during draft)
  - `id=<endpoint_id>` — iroh `EndpointId`
  - `rev=<opaque_8char_token>` — random or hashed token that changes whenever the device's display name or capabilities change (lets browsers skip redundant `Probe` calls)
- **No PII in multicast:** Display names, user names, and photos MUST NOT be placed in cleartext mDNS TXT records. Peers fetch display metadata over an encrypted QUIC `probe` only when the target allows discovery.
- **Deduplication with app-specific protocols:** An app that also speaks its own protocol (such as Waft's `waft/control/1`) MAY advertise both services using the same `EndpointId`; peers that speak the app-specific protocol deduplicate by `EndpointId` and upgrade automatically.

### 4.3 Serverless URI & QR Format (`peerdrop://`)

PeerDrop defines a compact, serverless URI suitable for copy-paste and QR codes:

```text
peerdrop://v1/<endpoint_id>?m=<push|pull>&r=<relay_url>&a=<ip:port>#<token>
```

- `v1` (`v0` during draft): Binding version.
- `<endpoint_id>`: Target peer's iroh `EndpointId`.
- `m` (mode): `"push"` (default — caller connects and sends `offer`) or `"pull"` (caller connects and sends `fetch`).
- `r` (optional, repeatable): Percent-encoded iroh relay URL hint.
- `a` (optional, repeatable): Direct `ip:port` socket address hint (IPv6 bracketed and percent-encoded).
- `#<token>` (optional URI fragment): Capability token (`pdt_...`). Its grant MUST match `m`: a `push` token with `m=push`, a `pull` token with `m=pull`. Placing the secret in the fragment prevents it from leaking in HTTP proxy logs or `Referer` headers if wrapped in web links.
- **App-level web wrappers:** Apps MAY wrap a `peerdrop://` payload inside their own HTTPS URL (for example `https://example.app/receive#<encoded>`) so people without an installed app land in a web client; web domains are never part of the PeerDrop specification itself.

### 4.4 First-Class Browser Operation (WASM)

Browsers cannot bind raw UDP sockets, run mDNS, or accept direct inbound QUIC connections. Under the iroh v1 binding, browsers are first-class peers in **both** directions via iroh's WASM relay transport (WebSocket / WebTransport):

- **Browser sending (push):** User scans or pastes a device's `peerdrop://v1/<id>?m=push#<token>` URI. Browser dials outbound over iroh WASM, exchanges `hello`, sends `offer` with its token proof, waits for `accept`, and streams each `File.stream()` chunk-by-chunk into a QUIC uni-stream, followed by the BLAKE3 trailer. Peak RAM stays constant regardless of file size.
- **Browser receiving (pull):** Sender creates an ephemeral `peerdrop://v1/<id>?m=pull#<token>` URI (or wraps it in a web URL). Browser dials outbound, exchanges `hello`, sends `fetch` with its token proof, receives `offer`, sends `accept`, and pipes incoming uni-streams directly into a browser download stream (Service Worker / File System Access API), checking the BLAKE3 trailer before it lets the download finish (§3.3).

### 4.5 Notes on Alternative Layer 2 Transport Bindings

Because Layer 1 does not depend on iroh types, other ecosystems can define sibling Layer 2 bindings (for example **Tailcat** over WireGuard/DERP, plain **TLS 1.3 + Yamux/TCP**, or **WebRTC DataChannels**) by specifying only:

1. How `peer_id` is formatted from the transport's authenticated key,
2. How the bidirectional control stream and unidirectional data streams map onto the transport's streams/channels, and
3. The transport's URI query parameters and discovery mechanism.

_(Peers must still share a Layer 2 transport — or connect through a dual-transport app/bridge — to exchange bytes directly.)_

---

## 5. Optional v1 Extensions

Send-only and pull-only clients do NOT need to implement extensions. Full peers advertise support in `hello.capabilities` / `profile.capabilities`.

### 5.1 Interactive PAKE Pairing (`"pake-pair"`)

Allows two full peers to establish long-lived two-way trust (pinning each other's `peer_id`) over an untrusted network using a short shared secret (QR token or verbal code), without revealing profile information before proving the secret:

1. Initiator opens a control stream and sends `pair_start { hint, commit }` where `commit = BLAKE3(initiator_pake_msg)`.
2. Responder replies `pair_hello { pake }` (its SPAKE2 message).
3. Initiator sends `pair_reveal { pake, proof }` proving knowledge of the derived shared key `K` bound to both `peer_id`s.
4. Responder verifies `commit` and `proof`, then sends `pair_confirm { proof, profile }`.
5. Initiator verifies responder's `proof`, sends its `profile`, and both devices display a 6-digit SAS verification code derived from `K` (optional when started from a high-entropy QR secret) before sending `pair_done { accepted }`.

_(Follows the same commit-reveal SPAKE2 pattern documented in Waft's ADR 0005.)_

### 5.2 Serverless Short-Code Rendezvous (`"short-code"`)

Allows two peers across the internet to connect using a short human-readable code (e.g. `42-tiger-lantern`) with **zero custom mailbox server**:

1. The code splits into a public **slot prefix** (e.g. `42-tiger`) and the full **PAKE password** (`42-tiger-lantern`).
2. The listening peer derives a deterministic temporary Ed25519 keypair from `BLAKE3("peerdrop/rendezvous/v1\0" || slot_prefix)`, binds an ephemeral iroh rendezvous endpoint (or publishes its record via pkarr / Mainline DHT), and answers a single control message `locate` with its real `EndpointAddr` (encrypted under or followed immediately by a SPAKE2 proof over the full code before any profile or offer is exchanged).
3. The joining peer derives the same rendezvous `EndpointId` from `slot_prefix`, connects, resolves the peer, and runs the transfer or pairing handshake authenticated by the full code.

---

## 6. Conformance Test Vectors & Implementation Plan

Before freezing `/peerdrop/1`, the standalone protocol kit (incubated in this repo first and structured to graduate to its own neutral repository) will ship deterministic golden fixtures and cross-implementation conformance tests covering:

1. **Control framing:** Exact byte encodings of `probe`, `profile`, `hello`, `offer` (file + dir + inline text), `accept` (selective + resume offset), `decline`, `fetch`, `cancel`, and `complete`, plus unknown-field ignoring.
2. **Data streams and resume:** Exact `"PDD1"` headers and trailers for fresh, resumed and unknown-length (`u64::MAX`) streams, with known BLAKE3 digests. A partial file larger than 128 KiB with one damaged byte in the middle restarts from `0`. A wrong trailer never produces a saved file. A non-zero `flags` byte is rejected.
3. **Capability tokens:** Fixed `(token_secret, challenge, issuer_id, holder_id, operation)` vectors for `token_id` and `mac`. Rejected cases: a proof replayed on a new session, a second proof on one challenge, a proof sent without `hello`, an `offer` proof used for `fetch`, swapped peer IDs, a `push` token used for `fetch`, a path outside the target folder, and a revoked or expired token.
4. **URI parsing:** Valid and invalid `peerdrop://v1/...` URIs, fragment token extraction, and percent-encoded hints.
5. **Path sanitization & abuse guards:** Traversal (`../`), absolute paths, Windows drive prefixes, NUL bytes, case collisions, oversized control frames, and WAN unsolicited-offer refusal.
6. **End-to-end interop:** Reference `peerdrop` Rust crate + tiny `peerdrop` CLI transferring bidirectionally with `waft-core` (native and browser WASM).
7. **Negotiation:** Each row of the §2.2 table, with one peer that lacks the capability. An `offer` with no `hello` succeeds between two baseline peers.

---

## 7. Open Before v1 Freezes

Implementers should expect these parts to change:

- **Delivery identity:** `transfer_id` does not yet separate a delivery from its retries, and a sender cannot ask for the result after it loses `complete`.
- **Results:** The `complete` statuses do not yet cover cancelled items or full storage, or say what proves each result.
- **Cancel during save:** The result is not defined when `cancel` arrives while a file is being saved. Waft's own rule is ADR 0021.
- **`max_uses`:** The rules for when a use is reserved, spent or given back are not defined, including for two deliveries at once and for a resumed delivery.
- **Storage limits:** The rules for limits while bytes arrive are not defined, including for files of unknown length.
