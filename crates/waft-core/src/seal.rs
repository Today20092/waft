//! Sealed sends (ADR 0012): a send encrypted before it goes into the blob
//! store, so any device can keep and serve it (its BLAKE3 hashes cover the
//! ciphertext) while only the recipient's devices can read it.
//!
//! - **Content key**: 32 random bytes per send. Each file gets its own key,
//!   HKDF-SHA256 of the content key with the file's index.
//! - **Files**: ChaCha20-Poly1305 in fixed 64 KiB chunks, STREAM style: the
//!   nonce is the chunk's number plus a last-chunk flag, so chunks can't be
//!   reordered, dropped or cut off, and any chunk decrypts on its own (a
//!   resumed or ranged fetch needs nothing before it).
//! - **Header**: the content key, the real names and sizes and the ciphertext
//!   root, signed by the sender's device key (Ed25519) and sealed to each
//!   recipient device: one X25519 exchange per device with a fresh ephemeral
//!   key, using the device's Ed25519 key in Montgomery form (as age does for
//!   ssh-ed25519). The recipient checks the sender's signature, not whoever
//!   served the bytes, and that the signed header names it among the
//!   recipients, so a recipient can't pass the send on as the sender's.

use chacha20poly1305::aead::{Aead, AeadInOut, Payload};
use chacha20poly1305::{ChaCha20Poly1305, KeyInit};
use curve25519_dalek::montgomery::MontgomeryPoint;
use hkdf::Hkdf;
use iroh::{EndpointId, SecretKey, Signature};
use iroh_blobs::Hash;
use serde::{Deserialize, Serialize};
use sha2::Sha256;

use crate::error::{CoreError, Result};

/// Plaintext bytes per chunk.
pub(crate) const CHUNK: usize = 64 * 1024;
/// Poly1305's tag, added to every chunk.
const TAG: usize = 16;
/// Ciphertext bytes per chunk.
pub(crate) const SEALED_CHUNK: usize = CHUNK + TAG;
const SIGNED: &[u8] = b"waft/seal/1 header\0";

/// One send's content key.
pub(crate) type ContentKey = [u8; 32];

/// What the recipient gets beside the ciphertext: the header, sealed to
/// each recipient device. The sender is in the clear (a holder sees it anyway).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Sealed {
    sender: EndpointId,
    /// The ephemeral X25519 key.
    eph: [u8; 32],
    /// The header key, wrapped once per recipient device.
    slots: Vec<Vec<u8>>,
    /// The header and its signature, under the header key.
    body: Vec<u8>,
}

impl Sealed {
    /// About how many bytes it takes to keep.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn len(&self) -> u64 {
        let slots: usize = self.slots.iter().map(Vec::len).sum();
        (32 + self.eph.len() + slots + self.body.len()) as u64
    }
}

#[derive(Serialize, Deserialize)]
struct Body {
    sender: EndpointId,
    root: Hash,
    key: ContentKey,
    files: Vec<(String, u64)>,
    /// The devices it is sealed for. Headers sealed before it was added
    /// leave it out, and are refused.
    #[serde(default)]
    recipients: Vec<EndpointId>,
    /// The plaintext collection's root, so a recipient asked for the same send
    /// directly can tell it is the same (ADR 0013, "take sends right away").
    /// Older senders leave it out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    plain: Option<Hash>,
    /// The direct PeerDrop delivery id of the send this held copy backs up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    delivery: Option<String>,
    /// Only a standby shares a direct offer's answer. Send again can
    /// reuse the delivery id, but it always gets a new attempt (ADR 0020).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    standby: Option<String>,
}

/// An opened header, its signature checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Opened {
    pub(crate) sender: EndpointId,
    /// The root of the ciphertext collection.
    pub(crate) root: Hash,
    pub(crate) key: ContentKey,
    /// The real names and plaintext sizes, in collection order.
    pub(crate) files: Vec<(String, u64)>,
    /// The plaintext collection's root, when the sender said.
    pub(crate) plain: Option<Hash>,
    /// The direct PeerDrop delivery id, when the sender said.
    pub(crate) delivery: Option<String>,
    pub(crate) standby: Option<String>,
}

pub(crate) fn new_key() -> ContentKey {
    random()
}

fn random() -> [u8; 32] {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).expect("the OS gives random bytes");
    bytes
}

/// The ciphertext size of a `plain`-byte file: a tag per chunk, and one
/// chunk even when empty.
pub(crate) fn sealed_len(plain: u64) -> u64 {
    plain + TAG as u64 * plain.div_ceil(CHUNK as u64).max(1)
}

pub(crate) fn kdf(ikm: &[u8], salt: &[u8], info: &[u8]) -> ChaCha20Poly1305 {
    let mut key = [0; 32];
    Hkdf::<Sha256>::new(Some(salt), ikm)
        .expand(info, &mut key)
        .expect("32 bytes is a valid length");
    ChaCha20Poly1305::new(&key.into())
}

fn file_cipher(key: &ContentKey, index: u32) -> ChaCha20Poly1305 {
    kdf(
        key,
        &[],
        &[b"waft/seal/1 file".as_slice(), &index.to_be_bytes()].concat(),
    )
}

fn chunk_nonce(counter: u64, last: bool) -> chacha20poly1305::Nonce {
    let mut nonce = [0; 12];
    nonce[..8].copy_from_slice(&counter.to_be_bytes());
    nonce[8] = last.into();
    nonce.into()
}

fn sealed_wrong() -> CoreError {
    CoreError::invalid("this send can't be opened: it isn't for this device or was changed")
}

/// Seals the header of a send whose ciphertext collection is `root`, for
/// each of `recipients`.
#[cfg(test)]
pub(crate) fn seal(
    sender: &SecretKey,
    recipients: &[EndpointId],
    root: Hash,
    key: &ContentKey,
    files: Vec<(String, u64)>,
    plain: Option<Hash>,
) -> Result<Sealed> {
    seal_with_delivery(sender, recipients, root, key, files, plain, (None, None))
}

pub(crate) fn seal_with_delivery(
    sender: &SecretKey,
    recipients: &[EndpointId],
    root: Hash,
    key: &ContentKey,
    files: Vec<(String, u64)>,
    plain: Option<Hash>,
    (delivery, standby): (Option<String>, Option<String>),
) -> Result<Sealed> {
    if recipients.is_empty() {
        return Err(CoreError::invalid("nobody to seal the send for"));
    }
    let me = sender.public();
    let body = serde_json::to_vec(&Body {
        sender: me,
        root,
        key: *key,
        files,
        recipients: recipients.to_vec(),
        plain,
        delivery,
        standby,
    })
    .map_err(|e| CoreError::invalid(e.to_string()))?;
    seal_body(sender, recipients, &body)
}

/// Signs `body` and seals it for each of `recipients`.
fn seal_body(sender: &SecretKey, recipients: &[EndpointId], body: &[u8]) -> Result<Sealed> {
    let me = sender.public();
    let sig = sender.sign(&[SIGNED, body].concat());
    let header_key = random();
    let e = random();
    let eph = MontgomeryPoint::mul_base_clamped(e).to_bytes();
    let mut slots = Vec::with_capacity(recipients.len());
    for r in recipients {
        let theirs = r.as_verifying_key().to_montgomery();
        slots.push(
            wrap(theirs.mul_clamped(e), &eph, &theirs.to_bytes())?
                .encrypt(&chunk_nonce(0, true), header_key.as_slice())
                .map_err(|_| sealed_wrong())?,
        );
    }
    let body = ChaCha20Poly1305::new(&header_key.into())
        .encrypt(
            &chunk_nonce(0, true),
            Payload {
                msg: &[body, &sig.to_bytes()].concat(),
                aad: &[me.as_bytes().as_slice(), &eph].concat(),
            },
        )
        .map_err(|_| sealed_wrong())?;
    Ok(Sealed {
        sender: me,
        eph,
        slots,
        body,
    })
}

/// The key that wraps the header key for one recipient.
fn wrap(shared: MontgomeryPoint, eph: &[u8; 32], recipient: &[u8; 32]) -> Result<ChaCha20Poly1305> {
    // A low-order point gives all zeros: no secret at all.
    if shared.to_bytes() == [0; 32] {
        return Err(sealed_wrong());
    }
    Ok(kdf(
        &shared.to_bytes(),
        &[eph.as_slice(), recipient].concat(),
        b"waft/seal/1 wrap",
    ))
}

impl Sealed {
    /// The device that signed it, as it claims; [`open`] checks it.
    pub(crate) fn sender(&self) -> EndpointId {
        self.sender
    }
}

/// The header key from the slot wrapped for `me`.
fn header_key(me: &SecretKey, sealed: &Sealed) -> Result<[u8; 32]> {
    let mine = me.public().as_verifying_key().to_montgomery();
    let shared = MontgomeryPoint(sealed.eph).mul_clamped(me.as_signing_key().to_scalar_bytes());
    let wrap = wrap(shared, &sealed.eph, &mine.to_bytes())?;
    sealed
        .slots
        .iter()
        .find_map(|slot| wrap.decrypt(&chunk_nonce(0, true), slot.as_slice()).ok())
        .ok_or_else(sealed_wrong)?
        .try_into()
        .map_err(|_| sealed_wrong())
}

const OUTDATED: &str =
    "this send was sealed by an older version of Waft: ask the sender to send it again";

/// Whether [`open`] refused a header sealed before headers named their
/// recipients (#377), rather than one that is wrong.
pub(crate) fn outdated(error: &CoreError) -> bool {
    matches!(error, CoreError::InvalidInput { reason } if reason == OUTDATED)
}

/// Opens a header sealed to `me`, checking the sender's signature.
pub(crate) fn open(me: &SecretKey, sealed: &Sealed) -> Result<Opened> {
    let header_key = header_key(me, sealed)?;
    let plain = ChaCha20Poly1305::new(&header_key.into())
        .decrypt(
            &chunk_nonce(0, true),
            Payload {
                msg: &sealed.body,
                aad: &[sealed.sender.as_bytes().as_slice(), &sealed.eph].concat(),
            },
        )
        .map_err(|_| sealed_wrong())?;
    let split = plain
        .len()
        .checked_sub(Signature::LENGTH)
        .ok_or_else(sealed_wrong)?;
    let (body, sig) = plain.split_at(split);
    let sig = Signature::from_bytes(sig.try_into().map_err(|_| sealed_wrong())?);
    sealed
        .sender
        .verify(&[SIGNED, body].concat(), &sig)
        .map_err(|_| sealed_wrong())?;
    let body: Body = serde_json::from_slice(body).map_err(|_| sealed_wrong())?;
    if body.sender != sealed.sender {
        return Err(sealed_wrong());
    }
    // A recipient could wrap the header key again for someone else.
    if body.recipients.is_empty() {
        return Err(CoreError::invalid(OUTDATED));
    }
    if !body.recipients.contains(&me.public()) {
        return Err(sealed_wrong());
    }
    Ok(Opened {
        sender: body.sender,
        root: body.root,
        key: body.key,
        files: body.files,
        plain: body.plain,
        delivery: body.delivery,
        standby: body.standby,
    })
}

/// `sealed`, sealed again for `to` as a Waft from before #377 did: its
/// signed header names no recipients.
#[cfg(test)]
pub(crate) fn as_before_377(sender: &SecretKey, to: &SecretKey, sealed: &Sealed) -> Sealed {
    let header_key = header_key(to, sealed).unwrap();
    let signed = ChaCha20Poly1305::new(&header_key.into())
        .decrypt(
            &chunk_nonce(0, true),
            Payload {
                msg: &sealed.body,
                aad: &[sealed.sender.as_bytes().as_slice(), &sealed.eph].concat(),
            },
        )
        .unwrap();
    let body = &signed[..signed.len() - Signature::LENGTH];
    let mut old: serde_json::Value = serde_json::from_slice(body).unwrap();
    old.as_object_mut().unwrap().remove("recipients");
    seal_body(sender, &[to.public()], old.to_string().as_bytes()).unwrap()
}

/// What a dishonest recipient could do: wrap the header key it opened again
/// for `to`, keeping the sender's signed header.
#[cfg(test)]
pub(crate) fn pass_on(me: &SecretKey, sealed: &Sealed, to: EndpointId) -> Sealed {
    let header_key = header_key(me, sealed).unwrap();
    let cipher = ChaCha20Poly1305::new(&header_key.into());
    let aad = |eph: &[u8; 32]| [sealed.sender.as_bytes().as_slice(), eph].concat();
    let signed = cipher
        .decrypt(
            &chunk_nonce(0, true),
            Payload {
                msg: &sealed.body,
                aad: &aad(&sealed.eph),
            },
        )
        .unwrap();
    let e = random();
    let eph = MontgomeryPoint::mul_base_clamped(e).to_bytes();
    let theirs = to.as_verifying_key().to_montgomery();
    let slot = wrap(theirs.mul_clamped(e), &eph, &theirs.to_bytes())
        .unwrap()
        .encrypt(&chunk_nonce(0, true), header_key.as_slice())
        .unwrap();
    let body = cipher
        .encrypt(
            &chunk_nonce(0, true),
            Payload {
                msg: &signed,
                aad: &aad(&eph),
            },
        )
        .unwrap();
    Sealed {
        sender: sealed.sender,
        eph,
        slots: vec![slot],
        body,
    }
}

/// Encrypts one file as it streams. A full chunk waits until more follows,
/// so the last one, even when full, carries the last-chunk flag.
pub(crate) struct Encryptor {
    cipher: ChaCha20Poly1305,
    counter: u64,
    buf: Vec<u8>,
}

impl Encryptor {
    pub(crate) fn new(key: &ContentKey, index: u32) -> Self {
        Self {
            cipher: file_cipher(key, index),
            counter: 0,
            buf: Vec::new(),
        }
    }

    /// The ciphertext ready so far.
    pub(crate) fn update(&mut self, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        self.update_into(data, &mut out);
        out
    }

    /// Appends the ciphertext ready so far to `out`.
    pub(crate) fn update_into(&mut self, data: &[u8], out: &mut Vec<u8>) {
        self.buf.extend_from_slice(data);
        // A cursor, then one shift of what is left: splitting the buffer at
        // each chunk copied the rest every time, quadratic in a big piece.
        let mut at = 0;
        while self.buf.len() - at > CHUNK {
            self.seal_into(at..at + CHUNK, false, out);
            at += CHUNK;
        }
        self.buf.drain(..at);
    }

    /// The last chunk.
    pub(crate) fn finish(mut self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.buf.len() + TAG);
        self.seal_into(0..self.buf.len(), true, &mut out);
        out
    }

    fn seal_into(&mut self, chunk: std::ops::Range<usize>, last: bool, out: &mut Vec<u8>) {
        let start = out.len();
        out.extend_from_slice(&self.buf[chunk]);
        let tag = self
            .cipher
            .encrypt_inout_detached(
                &chunk_nonce(self.counter, last),
                b"",
                (&mut out[start..]).into(),
            )
            .expect("ChaCha20-Poly1305 encrypts any chunk this size");
        out.extend_from_slice(&tag);
        self.counter += 1;
    }
}

/// Decrypts one file as it streams, refusing any change, reordering or
/// cut. [`Decryptor::at`] starts mid-file, at a chunk boundary.
pub(crate) struct Decryptor {
    cipher: ChaCha20Poly1305,
    counter: u64,
    buf: Vec<u8>,
}

impl Decryptor {
    // The browser only streams, so only resumes use it (`at`).
    #[cfg_attr(target_family = "wasm", allow(dead_code))]
    pub(crate) fn new(key: &ContentKey, index: u32) -> Self {
        Self::at(key, index, 0)
    }

    pub(crate) fn at(key: &ContentKey, index: u32, chunk: u64) -> Self {
        Self {
            cipher: file_cipher(key, index),
            counter: chunk,
            buf: Vec::new(),
        }
    }

    /// The plaintext ready so far.
    pub(crate) fn update(&mut self, data: &[u8]) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        self.update_into(data, &mut out)?;
        Ok(out)
    }

    /// Appends the plaintext ready so far to `out`.
    pub(crate) fn update_into(&mut self, data: &[u8], out: &mut Vec<u8>) -> Result<()> {
        self.buf.extend_from_slice(data);
        // A cursor, as in `Encryptor::update_into`.
        let mut at = 0;
        while self.buf.len() - at > SEALED_CHUNK {
            self.open_into(at..at + SEALED_CHUNK, false, out)?;
            at += SEALED_CHUNK;
        }
        self.buf.drain(..at);
        Ok(())
    }

    /// The last chunk; fails if the file was cut short.
    pub(crate) fn finish(mut self) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(self.buf.len());
        self.open_into(0..self.buf.len(), true, &mut out)?;
        Ok(out)
    }

    fn open_into(
        &mut self,
        chunk: std::ops::Range<usize>,
        last: bool,
        out: &mut Vec<u8>,
    ) -> Result<()> {
        let changed = || CoreError::invalid("a received file was changed on the way");
        let chunk = &self.buf[chunk];
        let (body, tag) = chunk.split_at(chunk.len().checked_sub(TAG).ok_or_else(changed)?);
        let start = out.len();
        out.extend_from_slice(body);
        let opened = self.cipher.decrypt_inout_detached(
            &chunk_nonce(self.counter, last),
            b"",
            (&mut out[start..]).into(),
            tag.try_into().expect("split at the tag's length"),
        );
        if opened.is_err() {
            // Never hand on a changed chunk's bytes.
            out.truncate(start);
            return Err(changed());
        }
        self.counter += 1;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encrypt(key: &ContentKey, index: u32, data: &[u8], piece: usize) -> Vec<u8> {
        let mut enc = Encryptor::new(key, index);
        let mut out = Vec::new();
        for part in data.chunks(piece.max(1)) {
            out.extend(enc.update(part));
        }
        out.extend(enc.finish());
        out
    }

    fn decrypt(key: &ContentKey, index: u32, data: &[u8], piece: usize) -> Result<Vec<u8>> {
        let mut dec = Decryptor::new(key, index);
        let mut out = Vec::new();
        for part in data.chunks(piece.max(1)) {
            out.extend(dec.update(part)?);
        }
        out.extend(dec.finish()?);
        Ok(out)
    }

    #[test]
    fn files_round_trip_at_every_chunk_boundary() {
        let key = new_key();
        for len in [0, 1, CHUNK - 1, CHUNK, CHUNK + 1, 2 * CHUNK, 3 * CHUNK + 7] {
            let data: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
            // Pieces that cut chunks anywhere, as a stream arrives.
            for piece in [1000, CHUNK, CHUNK + TAG + 3, 16 * CHUNK + 5] {
                let sealed = encrypt(&key, 3, &data, piece);
                assert_eq!(sealed.len() as u64, sealed_len(len as u64), "len {len}");
                assert_eq!(decrypt(&key, 3, &sealed, piece + 5).unwrap(), data);
            }
        }
    }

    /// The wipe is an optional feature of the crate: without it this doesn't compile.
    #[test]
    fn ciphers_wipe_their_key_on_drop() {
        fn wipes<T: zeroize::ZeroizeOnDrop>() {}
        wipes::<ChaCha20Poly1305>();
    }

    /// The bytes Waft 0.19 wrote, checked against OpenSSL (Python's `cryptography`):
    /// a dependency update must not change them, or held sends stop opening.
    #[test]
    fn sealed_bytes_stay_what_released_versions_wrote() {
        let key: ContentKey = std::array::from_fn(|i| i as u8);
        let data: Vec<u8> = (0..CHUNK + 5).map(|i| (i % 251) as u8).collect();
        let sealed = encrypt(&key, 7, &data, 4096);
        let hex = |bytes: &[u8]| data_encoding::HEXLOWER.encode(bytes);
        assert_eq!(
            hex(&<Sha256 as sha2::Digest>::digest(&sealed)),
            "119c15f5e47f8f54ef71eb8af965cec1e898de16c9c6fd94c4e446835332b283"
        );
        assert_eq!(decrypt(&key, 7, &sealed, 999).unwrap(), data);
    }

    /// A header Waft 0.19 sealed for the device whose key is all sevens.
    #[test]
    fn a_header_sealed_by_a_released_version_opens() {
        let me = SecretKey::from_bytes(&[7; 32]);
        let sealed: Sealed = serde_json::from_str(include_str!("seal.v0_19.json")).unwrap();
        let opened = open(&me, &sealed).unwrap();
        assert_eq!(opened.sender, SecretKey::from_bytes(&[9; 32]).public());
        assert_eq!(opened.root, Hash::from([1; 32]));
        assert_eq!(opened.key, [2; 32]);
        assert_eq!(opened.files, [("a.txt".into(), 5)]);
    }

    /// The stream is ADR 0012's chunks, whatever pieces it is fed in: each
    /// chunk sealed alone, its counter in the nonce, the last one flagged.
    #[test]
    fn the_stream_is_the_chunks_sealed_one_by_one() {
        let key = new_key();
        let data: Vec<u8> = (0..2 * CHUNK + 9).map(|i| (i % 249) as u8).collect();
        let cipher = file_cipher(&key, 4);
        let chunks: Vec<&[u8]> = data.chunks(CHUNK).collect();
        let want: Vec<u8> = chunks
            .iter()
            .enumerate()
            .flat_map(|(i, c)| {
                let last = i + 1 == chunks.len();
                cipher.encrypt(&chunk_nonce(i as u64, last), *c).unwrap()
            })
            .collect();
        assert_eq!(encrypt(&key, 4, &data, data.len()), want);
        assert_eq!(encrypt(&key, 4, &data, 777), want);
    }

    #[test]
    fn a_changed_cut_or_misplaced_file_is_refused() {
        let key = new_key();
        let data = vec![7u8; 2 * CHUNK];
        let sealed = encrypt(&key, 0, &data, CHUNK);
        let mut flipped = sealed.clone();
        flipped[10] ^= 1;
        assert!(decrypt(&key, 0, &flipped, 4096).is_err(), "a flipped bit");
        let cut = &sealed[..CHUNK + TAG];
        assert!(
            decrypt(&key, 0, cut, 4096).is_err(),
            "cut at a chunk boundary"
        );
        assert!(decrypt(&key, 0, &sealed[..sealed.len() - 1], 4096).is_err());
        let swapped = [&sealed[CHUNK + TAG..], &sealed[..CHUNK + TAG]].concat();
        assert!(
            decrypt(&key, 0, &swapped, 4096).is_err(),
            "chunks reordered"
        );
        assert!(
            decrypt(&key, 1, &sealed, 4096).is_err(),
            "another file's place"
        );
        assert!(
            decrypt(&new_key(), 0, &sealed, 4096).is_err(),
            "another key"
        );
    }

    #[test]
    fn a_resumed_fetch_decrypts_from_any_chunk() {
        let key = new_key();
        let data: Vec<u8> = (0..3 * CHUNK + 100).map(|i| i as u8).collect();
        let sealed = encrypt(&key, 2, &data, 9999);
        let mut dec = Decryptor::at(&key, 2, 2);
        let mut tail = dec.update(&sealed[2 * (CHUNK + TAG)..]).unwrap();
        tail.extend(dec.finish().unwrap());
        assert_eq!(tail, data[2 * CHUNK..]);
    }

    fn files() -> Vec<(String, u64)> {
        vec![("Trip/a.jpg".into(), 5), ("note.txt".into(), 0)]
    }

    #[test]
    fn a_header_opens_for_each_recipient_and_names_the_signer() {
        let (sender, phone, laptop) = (
            SecretKey::generate(),
            SecretKey::generate(),
            SecretKey::generate(),
        );
        let key = new_key();
        let root = Hash::new(b"ciphertext");
        let sealed = seal(
            &sender,
            &[phone.public(), laptop.public()],
            root,
            &key,
            files(),
            Some(Hash::new(b"plaintext")),
        )
        .unwrap();
        for me in [&phone, &laptop] {
            let opened = open(me, &sealed).unwrap();
            assert_eq!(opened.sender, sender.public());
            assert_eq!(
                (opened.root, opened.key, opened.files),
                (root, key, files())
            );
            assert_eq!(opened.plain, Some(Hash::new(b"plaintext")));
        }
        let json = serde_json::to_string(&sealed).unwrap();
        assert!(!json.contains("Trip"), "names stay sealed");
        assert!(
            open(&SecretKey::generate(), &sealed).is_err(),
            "not a recipient"
        );
    }

    #[test]
    fn a_tampered_or_resigned_header_is_refused() {
        let (sender, phone) = (SecretKey::generate(), SecretKey::generate());
        let sealed = seal(
            &sender,
            &[phone.public()],
            Hash::new(b"x"),
            &new_key(),
            files(),
            None,
        )
        .unwrap();
        let mut changed = sealed.clone();
        let last = changed.body.len() - 1;
        changed.body[last] ^= 1;
        assert!(open(&phone, &changed).is_err(), "a changed body");
        // Someone else claims to be the sender: the signature doesn't verify.
        let mut claimed = sealed.clone();
        claimed.sender = SecretKey::generate().public();
        assert!(open(&phone, &claimed).is_err(), "another sender");
        // Bravo wraps the header key again for Charlie: the signed header
        // doesn't name Charlie.
        let charlie = SecretKey::generate();
        assert!(open(&charlie, &pass_on(&phone, &sealed, charlie.public())).is_err());
        assert!(open(&phone, &pass_on(&phone, &sealed, phone.public())).is_ok());
        // Sealed before headers named their recipients: refused, and said so.
        let mut old = serde_json::to_value(Body {
            sender: sender.public(),
            root: Hash::new(b"x"),
            key: new_key(),
            files: files(),
            recipients: vec![phone.public()],
            plain: None,
            delivery: None,
            standby: None,
        })
        .unwrap();
        old.as_object_mut().unwrap().remove("recipients");
        let old = seal_body(&sender, &[phone.public()], old.to_string().as_bytes()).unwrap();
        let err = open(&phone, &old).unwrap_err();
        assert!(outdated(&err), "{err}");
        assert!(!outdated(&open(&charlie, &sealed).unwrap_err()));
        // A low-order ephemeral key gives no shared secret.
        let mut zero = sealed;
        zero.eph = [0; 32];
        assert!(open(&phone, &zero).is_err());
    }
}
