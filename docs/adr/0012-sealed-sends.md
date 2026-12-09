# 0012: Sealed sends

Status: accepted (2026-12-04)

## Context

Issue #128 lets a desktop hold a send until its recipient comes back online. Decision 4 there says every held send is encrypted end to end, whoever holds it, and the recipient checks the sender's signature, not the holder's; decision 8 says any device in the recipient's My devices can open it. iroh-blobs verifies bytes by BLAKE3 but stores them in the clear (`docs/research/store-and-forward.md` §2), so the blindness has to come from Waft.

## Decision

A **sealed send** is encrypted before its collection is made, then hashed, so a holder can check and serve the ciphertext without reading it (`crates/waft-core/src/seal.rs`).

- **Content key:** 32 random bytes per send. Each file's key is HKDF-SHA256 of it with the file's index (`waft/seal/1 file`).
- **Files:** ChaCha20-Poly1305 over 64 KiB plaintext chunks, in the STREAM construction: the nonce is the chunk number and a last-chunk flag. Chunks can't be reordered, dropped, swapped between files or cut off at a chunk boundary, and any chunk decrypts on its own, so a resumed fetch (from the sender or a holder) needs nothing before it. A file of `n` bytes becomes `n + 16 × max(1, ⌈n / 64 KiB⌉)` bytes.
- **Collection:** the ciphertext files under the opaque names `0`, `1`, …; a holder learns the file count and sizes, never names.
- **Header:** the ciphertext root, the content key, the real names and plaintext sizes and the ids of the recipient devices, signed with the sender's Ed25519 device key, then encrypted under a random header key. That key is wrapped once per recipient device: X25519 between a fresh ephemeral key and the device key in Montgomery form (the birational map age uses for ssh-ed25519 recipients; the secret scalar is the clamped SHA-512 half of the Ed25519 seed), HKDF-SHA256 over the shared secret, salted with both public keys. The sender's id is in the clear. The recipient tries each wrap, checks the signature, that the header names this device among its recipients and that it matches the collection (root, count, each ciphertext size).
- **Carrying it:** the header travels on `waft/control/1` beside the root (`OfferMsg.sealed`), not in the blob store. Plain offers leave the field out, so older peers and plain sends are unchanged.
- **Receiving:** every receive target decrypts as it writes: the desktop folder (into the `.waft-part` file, instead of moving the blob out), the host `FileSink` (Android), and the browser's stream. The core API is `Inner::seal_content` (send) and `Inner::open_sealed` with `Fetch.opened` (receive).
- **Crates:** RustCrypto `chacha20poly1305`, `hkdf`, `sha2` and `curve25519-dalek` (already in the tree through iroh), all permissive and building for wasm32.

## Consequences

- Only Waft devices can open a sealed send: a sealed Content refuses links, LocalSend and Wormhole, and an older Waft peer would save opaque ciphertext, so only a holder (stage 3) seals, and only towards devices it knows run it.
- Sealing reads the imported plaintext back out of the store, so a send sits in the store twice while it is sealed (on desktop the plaintext is usually read in place).
- A sealed folder receive can't move the blob out of the store; it writes the plaintext once and the ciphertext waits for garbage collection.
- The device key now also decrypts. A leaked device key opens the sends sealed to it, as it already lets someone pose as the device. Removing a device from My devices stops new sends being sealed to it, not old ones.
- A recipient holds the header key, so it could wrap it again for a third device and offer the send as held, posing as the sender and getting the sender's consent rules (#352). The signed recipient list stops that. The ids sit inside the encrypted header, so a holder learns no more than before.
- Headers sealed before the recipient list was added (2026-12-04 to 2026-12-08) don't name their recipients and are refused with "sealed by an older version of Waft"; a held send in that format ends as declined, and its sender can send it again. Older receivers ignore the new field, so a new sender's sends still open there.
- A per-pair key stored at pairing (the research's other option) would need a migration for every Contact; deriving from the device key needs none.
