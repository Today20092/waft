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

## 2. Conformance Profiles

Implementations may adopt one of three profiles:

1. **Send-Only Client** _(minimal)_: Dials a receiver, sends `Offer`, streams accepted items on data streams, handles `Decline`/`Cancel`/`Complete`. Needs no incoming listener, no mDNS responder, and no persistent storage.
2. **Pull-Only Client** _(e.g. browser receiver)_: Dials a sender's pull URI, sends `Fetch`, replies `Accept`, reads data streams and verifies digests. Needs no incoming listener.
3. **Full Peer**: Implements both push and pull, responds to LAN discovery (`Probe`), enforces default LAN/WAN consent policies, and supports issuing/verifying Capability Tokens. Optional extensions (`pake-pair`, `short-code`) layer cleanly on top.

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
	"capabilities": ["text", "resume", "fetch", "pake-pair", "short-code"]
}
```

If private or refusing discovery, the receiver responds with:

```json
{ "type": "refused", "reason": "not_discoverable" }
```

`device_kind` is one of `"desktop"`, `"phone"`, `"tablet"`, `"web"`, `"cli"`, `"service"`, or `"other"`. Unknown values MUST map to `"other"`.

#### Optional Session Greeting (`hello` → `hello`)

Full peers MAY exchange `hello` on a control stream before `offer` or `fetch` to negotiate capabilities; send-only clients MAY skip `hello` and send `offer` directly as the first message to save a round trip.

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
- `auth`: Optional capability token proof (§3.5).
- `items`: Non-empty array (max `10,000` items). Each item has a unique `id` within the transfer (1–64 ASCII chars):
  - `kind: "file"`: `path` is a relative POSIX path separated by `/` (§3.6). `size` is an optional `u64` (`null`/omitted for live streams or unknown-length pipes). `blake3` is an optional 64-char lowercase hex BLAKE3 digest of the full file (`null`/omitted when streaming single-pass with a data-stream trailer).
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
- **Byte-offset resume:** If `offset > 0`, the receiver MUST include `prefix_blake3` — the BLAKE3 hash of the first `min(offset, 65536)` bytes plus the last `min(offset, 65536)` bytes of the receiver's partial file (concatenated as `BLAKE3(head || tail)` where `head = file[0..min(offset, 65536)]` and `tail = file[offset - min(offset, 65536)..offset]`).
  - The sender verifies `prefix_blake3` against its source file before seeking to `offset`.
  - If the prefix hash does **not** match (the source file changed), the sender MUST stream from `offset = 0` instead (signaled in the data stream header's `offset` field) so the receiver overwrites its stale partial file cleanly.

**Or receiver replies `decline`:**

```json
{
	"type": "decline",
	"transfer_id": "0194f1c2-8a7b-7e10-9c3d-123456789abc",
	"reason": "user_declined"
}
```

Standard `reason` codes: `"user_declined"`, `"unauthorized"`, `"token_invalid"`, `"token_expired"`, `"busy"`, `"too_large"`, `"unsupported"`, `"internal"`.

#### Pull Transfer (`fetch` → `offer` → `accept` → Data Streams → `complete`)

Used when the **receiver** initiates the connection — such as opening a share URI in a browser tab or CLI without running a listener:

1. Receiver connects outbound and sends:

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
2. Sender verifies `auth` (or open share session) and replies with a normal `offer` (or `decline` with `"token_invalid"` / `"token_expired"`).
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
| raw file bytes ...                                | [trailer: 32 B]  |
+---------------------------------------------------+------------------+
```

Field definitions:

- `magic`: ASCII `"PDD1"` (`0x50 0x44 0x44 0x31`, PeerDrop Data v1).
- `flags`: Bitmask (`u8`):
  - `0x01` (`HAS_TRAILER_BLAKE3`): A 32-byte raw BLAKE3 digest immediately follows the raw file bytes before stream `FIN`.
  - Bits `1..7`: Reserved (`0` in v1; receivers MUST ignore unknown non-critical flags or reject if incompatible).
- `tid_len` + `transfer_id`: UTF-8 bytes matching the accepted `transfer_id`.
- `iid_len` + `item_id`: UTF-8 bytes matching an accepted file item's `id`.
- `offset`: Big-endian `u64` byte offset where this stream begins (`0` for a fresh file or when resuming was rejected due to a changed source file; otherwise matches `accept.items[i].offset`).
- `body_len`: Big-endian `u64` exact byte length of the raw file slice being sent (`file_size - offset`), OR `0xFFFF_FFFF_FFFF_FFFF` (`u64::MAX`) when streaming an unknown-length source (e.g. `stdin` pipe).
- **Raw file bytes:** Streamed immediately after the header with zero chunk framing overhead.
- **Optional 32-byte BLAKE3 trailer (`flags & 0x01`):**
  - Computed over **the exact raw file bytes carried in this stream** (`[offset .. offset + body_len]`).
  - For a fresh transfer (`offset == 0`), this equals the full-file BLAKE3 digest.
  - Because the digest covers the streamed bytes in one pass, browsers (`File.stream()`) and pipes never need to read a file twice, and resumed transfers never need to re-hash `[0 .. offset]` on the sender.
  - When `body_len == u64::MAX` and `HAS_TRAILER_BLAKE3` is set, the receiver holds a rolling 32-byte tail buffer until stream `FIN`, treating the final 32 bytes as the trailer digest.
  - If `offer` supplied a non-null upfront `blake3` and `offset == 0`, the receiver verifies the full received file against it (and against the trailer if also present).

### 3.4 Capability Tokens (v1 Core Auth)

Capability tokens let a receiver grant revocable, scoped access to CLIs, scripts, embedded apps, or browser sessions with zero interactive pairing ceremony.

- **Secret format:** 32 cryptographically random bytes encoded as unpadded base64url with prefix `pdt_` (47 characters total).
- **Token ID (`token_id`):** First 8 bytes of `BLAKE3("peerdrop/token-id/v1\0" || token_secret_bytes)`, encoded as 16 lowercase hex characters. Allows the receiver to look up the matching token record in O(1) without storing raw tokens in plaintext if it prefers.
- **Wire proof (`mac`):** Never transmit the raw token secret inside JSON. Instead compute a transcript-bound keyed BLAKE3 MAC:

  ```text
  mac = BLAKE3_keyed(
    key = token_secret_bytes,
    msg = "peerdrop/auth/v1\0" || receiver_peer_id || "\0" || sender_peer_id
  )
  ```

  Encoded as 64 lowercase hex characters. Binding both authenticated transport peer IDs prevents replay across peers or connections.
- **Receiver-side scopes (local policy, never trusted from the sender):**
  - `policy`: `"ask"` (still prompts the user, even over WAN) or `"auto_accept"` (accepts without prompting into a configured folder).
  - Optional `target_dir`, `expires_at`, `max_uses` (e.g. `1` for one-shot links), and human `label`.
  - Deleting the token locally revokes it immediately.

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
- `#<token>` (optional URI fragment): Capability token (`pdt_...`). Placing the secret in the fragment prevents it from leaking in HTTP proxy logs or `Referer` headers if wrapped in web links.
- **App-level web wrappers:** Apps MAY wrap a `peerdrop://` payload inside their own HTTPS URL (for example `https://example.app/receive#<encoded>`) so people without an installed app land in a web client; web domains are never part of the PeerDrop specification itself.

### 4.4 First-Class Browser Operation (WASM)

Browsers cannot bind raw UDP sockets, run mDNS, or accept direct inbound QUIC connections. Under the iroh v1 binding, browsers are first-class peers in **both** directions via iroh's WASM relay transport (WebSocket / WebTransport):

- **Browser sending (push):** User scans or pastes a device's `peerdrop://v1/<id>?m=push#<token>` URI. Browser dials outbound over iroh WASM, sends `offer` (with `blake3: null`), waits for `accept`, and streams each `File.stream()` chunk-by-chunk into a QUIC uni-stream with `HAS_TRAILER_BLAKE3` set. Peak RAM stays constant regardless of file size.
- **Browser receiving (pull):** Sender creates an ephemeral `peerdrop://v1/<id>?m=pull#<token>` URI (or wraps it in a web URL). Browser dials outbound, sends `fetch`, receives `offer`, sends `accept`, and pipes incoming uni-streams directly into a browser download stream (Service Worker / File System Access API), checking the 32-byte BLAKE3 trailer on completion.

### 4.5 Notes on Alternative Layer 2 Transport Bindings

Because Layer 1 does not depend on iroh types, other ecosystems can define sibling Layer 2 bindings (for example **Tailcat** over WireGuard/DERP, plain **TLS 1.3 + Yamux/TCP**, or **WebRTC DataChannels**) by specifying only:

1. How `peer_id` is formatted from the transport's authenticated key,
2. How the bidirectional control stream and unidirectional data streams map onto the transport's streams/channels, and
3. The transport's URI query parameters and discovery mechanism.

_(Peers must still share a Layer 2 transport — or connect through a dual-transport app/bridge — to exchange bytes directly.)_

---

## 5. Optional v1 Extensions

Minimal Send-Only and Pull-Only clients do NOT need to implement extensions. Full peers advertise support in `hello.capabilities` / `profile.capabilities`.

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
2. **Data stream framing:** Exact `"PDD1"` binary headers for fresh fixed-length, resumed offset, unknown-length (`u64::MAX`), and `HAS_TRAILER_BLAKE3` streams, with known BLAKE3 digests.
3. **Capability token MACs:** Fixed `(token_secret, receiver_id, sender_id)` vectors verifying `token_id` and transcript-bound `mac`.
4. **URI parsing:** Valid and invalid `peerdrop://v1/...` URIs, fragment token extraction, and percent-encoded hints.
5. **Path sanitization & abuse guards:** Traversal (`../`), absolute paths, Windows drive prefixes, NUL bytes, case collisions, oversized control frames, and WAN unsolicited-offer refusal.
6. **End-to-end interop:** Reference `peerdrop` Rust crate + tiny `peerdrop` CLI transferring bidirectionally with `waft-core` (native and browser WASM).
