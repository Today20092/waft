//! The encrypted exchange of a Peer link (ADR 0025): who the other device is,
//! and the Wi-Fi credentials, over a channel anyone nearby can hear or change.
//!
//! Two requests, each with one answer. The side that asks is the initiator
//! (later the Wi-Fi host), the side that answers the responder:
//!
//! ```text
//! open      1 | 1 | intent | eph_i | marks
//! opened    1 | 2 | eph_r | seal(id_r | sig_r | card)
//! handover  1 | 3 | eph_r | seal(id_i | sig_i | wifi, address, name)
//! answer    1 | 4 | seal(answer)
//! refused   1 | 0
//! ```
//!
//! Both X25519 keys are fresh, so recorded traffic stays unreadable. Each
//! sealed part has its own key, used once, and covers all that came before it.
//! Each signature covers both fresh keys, so it can't be used again elsewhere;
//! the initiator's also names the responder.
//!
//! The marks let a device that hides from strangers answer its Contacts: one
//! for each Contact of the initiator, which only that Contact can recognise.

use std::collections::HashSet;

use chacha20poly1305::ChaCha20Poly1305;
use chacha20poly1305::aead::{Aead, Payload};
use curve25519_dalek::montgomery::MontgomeryPoint;
use iroh::{EndpointAddr, EndpointId, SecretKey, Signature};
use serde::{Deserialize, Serialize};

use super::WifiNetwork;
use crate::DeviceKind;
use crate::error::{CoreError, Result};
use crate::platform::random_bytes;

const VERSION: u8 = 1;
const REFUSED: u8 = 0;
const OPEN: u8 = 1;
const OPENED: u8 = 2;
const HANDOVER: u8 = 3;
const ANSWER: u8 = 4;

/// The refusal: says nothing about this device.
pub(super) const REFUSAL: [u8; 2] = [VERSION, REFUSED];
/// A hard limit for each incoming Bluetooth message.
pub(super) const MAX_MESSAGE: usize = 24 * 1024;
/// The bytes of one mark.
const MARK: usize = 16;
/// Made-up marks fill an `open` up to a multiple of this, so it doesn't tell
/// how many Contacts its sender has.
const MARKS_STEP: usize = 8;

/// What an `open` is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Intent {
    /// To list the device, without keeping a session.
    Probe = 0,
    /// To hand over Wi-Fi, the responder keeps a session.
    Handover = 1,
}

/// How a device shows itself in Nearby. Cleaned when read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Card {
    pub(super) name: String,
    pub(super) kind: DeviceKind,
}

/// What the Wi-Fi host gives the device it sends to.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Handover {
    pub(super) wifi: WifiNetwork,
    /// Where the host listens on that network.
    pub(super) addr: EndpointAddr,
    pub(super) name: String,
    pub(super) kind: DeviceKind,
}

/// How the responder took a handover.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Answer {
    /// It is on the network, and dials the host.
    Joined,
    /// Its person or its system said no, or the network didn't answer.
    NotJoined,
    /// It is using another Peer link.
    Busy,
    /// From a newer version.
    #[serde(other)]
    Unknown,
}

fn wrong() -> CoreError {
    CoreError::network("the nearby device's Bluetooth answer can't be trusted")
}

pub(super) fn is_open(message: &[u8]) -> bool {
    message.starts_with(&[VERSION, OPEN])
}

/// The session a handover belongs to.
pub(super) fn session_of(message: &[u8]) -> Option<[u8; 32]> {
    let rest = message.strip_prefix(&[VERSION, HANDOVER])?;
    rest.first_chunk().copied()
}

/// What `opener` puts in an `open` with `eph` for the Contact at the other end
/// of `me` and `other`, whose Bluetooth hint is `hint`. Only these two can make
/// it: it comes from the secret their device keys share. Knowing their public
/// keys, which any shared network shows, isn't enough.
fn mark(
    me: &SecretKey,
    other: EndpointId,
    opener: EndpointId,
    eph: &[u8; 32],
    hint: &[u8; 8],
) -> [u8; MARK] {
    let theirs = other.as_verifying_key().to_montgomery();
    let shared = theirs.mul_clamped(me.as_signing_key().to_scalar_bytes());
    let key = blake3::derive_key("waft/peer-link/1 contact", shared.as_bytes());
    let said = [opener.as_bytes().as_slice(), eph, hint].concat();
    let hash = blake3::keyed_hash(&key, &said);
    *hash.as_bytes().first_chunk().expect("a hash is longer")
}

/// Which of `contacts` sent `open` to this device while its hint was `hint`,
/// and that message's fresh key. `None`: a stranger did, or one who repeats
/// what a Contact said to another device, or under an earlier hint.
pub(super) fn contact_in(
    open: &[u8],
    me: &SecretKey,
    contacts: &[EndpointId],
    hint: &[u8; 8],
) -> Option<(EndpointId, [u8; 32])> {
    let (eph, marks) = open.get(3..)?.split_first_chunk::<32>()?;
    let marks: HashSet<&[u8; MARK]> = marks.as_chunks().0.iter().collect();
    let by = (contacts.iter()).find(|c| marks.contains(&mark(me, **c, **c, eph, hint)))?;
    Some((*by, *eph))
}

fn agree(secret: [u8; 32], theirs: &[u8; 32]) -> Result<[u8; 32]> {
    let shared = MontgomeryPoint(*theirs).mul_clamped(secret).to_bytes();
    // A low-order point gives all zeros: no secret at all.
    if shared == [0; 32] {
        return Err(wrong());
    }
    Ok(shared)
}

/// The keys and messages of one exchange so far.
struct Channel {
    shared: [u8; 32],
    eph_i: [u8; 32],
    eph_r: [u8; 32],
    /// Every byte sent before the next sealed part: what that part covers.
    said: Vec<u8>,
}

impl Channel {
    /// The key of one sealed `part`. Each part is sealed once in an exchange,
    /// so its nonce can stay zero.
    fn cipher(&self, part: u8) -> ChaCha20Poly1305 {
        crate::seal::kdf(
            &self.shared,
            &[self.eph_i, self.eph_r].concat(),
            &[b"waft/peer-link/1 ".as_slice(), &[part]].concat(),
        )
    }

    /// `head` followed by `plain`, sealed.
    fn seal(&mut self, part: u8, head: &[u8], plain: &[u8]) -> Result<Vec<u8>> {
        self.said.extend(head);
        let payload = Payload {
            msg: plain,
            aad: &self.said,
        };
        let sealed = self
            .cipher(part)
            .encrypt(&Default::default(), payload)
            .map_err(|_| wrong())?;
        self.said.extend(&sealed);
        Ok([head, &sealed].concat())
    }

    /// Opens what follows the first `head` bytes of `message`.
    fn open(&mut self, part: u8, head: usize, message: &[u8]) -> Result<Vec<u8>> {
        let (head, sealed) = message.split_at_checked(head).ok_or_else(wrong)?;
        self.said.extend(head);
        let payload = Payload {
            msg: sealed,
            aad: &self.said,
        };
        let plain = self
            .cipher(part)
            .decrypt(&Default::default(), payload)
            .map_err(|_| wrong())?;
        self.said.extend(sealed);
        Ok(plain)
    }

    /// What a device signs: this exchange, its part in it, whom it speaks to
    /// (once it knows), and what it says.
    fn signed(&self, part: u8, to: Option<EndpointId>, body: &[u8]) -> Vec<u8> {
        let to = to.map(|id| *id.as_bytes());
        [
            b"waft/peer-link/1 signed\0".as_slice(),
            &[part],
            &self.eph_i,
            &self.eph_r,
            to.as_ref().map_or(&[], |id| id.as_slice()),
            body,
        ]
        .concat()
    }

    fn sign(&self, me: &SecretKey, part: u8, to: Option<EndpointId>, body: &[u8]) -> Vec<u8> {
        let sig = me.sign(&self.signed(part, to, body)).to_bytes();
        [me.public().as_bytes().as_slice(), &sig, body].concat()
    }

    /// Who signed `plain`, and what they said.
    fn verify<'a>(
        &self,
        part: u8,
        to: Option<EndpointId>,
        plain: &'a [u8],
    ) -> Result<(EndpointId, &'a [u8])> {
        let (id, rest) = plain.split_first_chunk::<32>().ok_or_else(wrong)?;
        let (sig, body) = rest
            .split_first_chunk::<{ Signature::LENGTH }>()
            .ok_or_else(wrong)?;
        let id = EndpointId::from_bytes(id).map_err(|_| wrong())?;
        id.verify(&self.signed(part, to, body), &Signature::from_bytes(sig))
            .map_err(|_| wrong())?;
        Ok((id, body))
    }
}

/// The initiator, waiting for `opened`.
pub(super) struct Opening {
    secret: [u8; 32],
    eph: [u8; 32],
    message: Vec<u8>,
}

impl Opening {
    pub(super) fn new(intent: Intent) -> Self {
        let secret = random_bytes();
        let eph = MontgomeryPoint::mul_base_clamped(secret).to_bytes();
        Self {
            secret,
            eph,
            message: [[VERSION, OPEN, intent as u8].as_slice(), &eph].concat(),
        }
    }

    /// Marks it for `contacts`, in case the device with `hint` is one of them.
    pub(super) fn marked(
        mut self,
        me: &SecretKey,
        contacts: &[EndpointId],
        hint: Option<[u8; 8]>,
    ) -> Self {
        let mark = |c: &EndpointId| hint.map(|hint| mark(me, *c, me.public(), &self.eph, &hint));
        let mut marks: Vec<[u8; MARK]> = contacts.iter().filter_map(mark).collect();
        let full = marks.len().max(1).next_multiple_of(MARKS_STEP);
        marks.resize_with(full, random_bytes);
        // In no order of their own, or the made-up ones would be the last.
        marks.sort_unstable();
        self.message.extend(marks.as_flattened());
        self
    }

    pub(super) fn message(&self) -> Vec<u8> {
        self.message.clone()
    }

    /// Who answered, and how it shows itself. `None`: it refused.
    pub(super) fn opened(self, answer: &[u8]) -> Result<Option<(Initiator, Card)>> {
        if answer == REFUSAL {
            return Ok(None);
        }
        let rest = answer.strip_prefix(&[VERSION, OPENED]).ok_or_else(wrong)?;
        let eph_r = *rest.first_chunk().ok_or_else(wrong)?;
        let mut channel = Channel {
            shared: agree(self.secret, &eph_r)?,
            eph_i: self.eph,
            eph_r,
            said: self.message,
        };
        let plain = channel.open(OPENED, 2 + 32, answer)?;
        let (peer, body) = channel.verify(OPENED, None, &plain)?;
        let card = read_card(body)?;
        Ok(Some((Initiator { channel, peer }, card)))
    }
}

/// The initiator, once it knows who it talks to.
pub(super) struct Initiator {
    channel: Channel,
    pub(super) peer: EndpointId,
}

impl Initiator {
    /// The handover, for [`Self::peer`] alone.
    pub(super) fn hand_over(&mut self, me: &SecretKey, handover: &Handover) -> Result<Vec<u8>> {
        let body = serde_json::to_vec(handover).map_err(|e| CoreError::invalid(e.to_string()))?;
        let plain = self.channel.sign(me, HANDOVER, Some(self.peer), &body);
        let head = [[VERSION, HANDOVER].as_slice(), &self.channel.eph_r].concat();
        self.channel.seal(HANDOVER, &head, &plain)
    }

    /// How it took the handover. `None`: it refused.
    pub(super) fn answer(mut self, message: &[u8]) -> Result<Option<Answer>> {
        if message == REFUSAL {
            return Ok(None);
        }
        if !message.starts_with(&[VERSION, ANSWER]) {
            return Err(wrong());
        }
        let plain = self.channel.open(ANSWER, 2, message)?;
        Ok(Some(serde_json::from_slice(&plain).map_err(|_| wrong())?))
    }
}

/// The responder, waiting for a handover.
pub(super) struct Responder(Channel);

impl Responder {
    /// Answers `open` with `card`. Also returns the session, by its id, when
    /// the initiator means to hand over.
    #[allow(clippy::type_complexity)]
    pub(super) fn open(
        me: &SecretKey,
        open: &[u8],
        card: Card,
    ) -> Result<(Vec<u8>, Option<([u8; 32], Self)>)> {
        let (&intent, eph_i) = open
            .strip_prefix(&[VERSION, OPEN])
            .and_then(<[u8]>::split_first)
            .ok_or_else(wrong)?;
        let eph_i = *eph_i.first_chunk().ok_or_else(wrong)?;
        let keep = intent == Intent::Handover as u8;
        if !keep && intent != Intent::Probe as u8 {
            return Err(wrong());
        }
        let secret = random_bytes();
        let eph_r = MontgomeryPoint::mul_base_clamped(secret).to_bytes();
        let mut channel = Channel {
            shared: agree(secret, &eph_i)?,
            eph_i,
            eph_r,
            said: open.to_vec(),
        };
        let plain = channel.sign(
            me,
            OPENED,
            None,
            &serde_json::to_vec(&card).map_err(|_| wrong())?,
        );
        let head = [[VERSION, OPENED].as_slice(), &eph_r].concat();
        let message = channel.seal(OPENED, &head, &plain)?;
        Ok((message, keep.then_some((eph_r, Self(channel)))))
    }

    /// Who hands over, and what. Ends the session: it takes one handover.
    pub(super) fn accept(
        mut self,
        me: EndpointId,
        message: &[u8],
    ) -> Result<(EndpointId, Handover, Answering)> {
        let plain = self.0.open(HANDOVER, 2 + 32, message)?;
        let (from, body) = self.0.verify(HANDOVER, Some(me), &plain)?;
        let handover = serde_json::from_slice(body).map_err(|_| wrong())?;
        Ok((from, handover, Answering(self.0)))
    }
}

/// The responder, with a handover to answer.
pub(super) struct Answering(Channel);

impl Answering {
    pub(super) fn answer(mut self, answer: Answer) -> Result<Vec<u8>> {
        let plain = serde_json::to_vec(&answer).map_err(|e| CoreError::invalid(e.to_string()))?;
        self.0.seal(ANSWER, &[VERSION, ANSWER], &plain)
    }
}

fn read_card(bytes: &[u8]) -> Result<Card> {
    let mut card: Card = serde_json::from_slice(bytes).map_err(|_| wrong())?;
    card.name = clean_name(&card.name);
    Ok(card)
}

pub(super) fn clean_name(name: &str) -> String {
    match crate::text::clean_name(name) {
        name if name.is_empty() => "Device".into(),
        name => name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card() -> Card {
        Card {
            name: "Bravo".into(),
            kind: DeviceKind::Phone,
        }
    }

    fn handover(me: &SecretKey) -> Handover {
        Handover {
            wifi: WifiNetwork {
                ssid: "AndroidShare_1".into(),
                password: Some("correct horse".into()),
                wpa3_only: false,
            },
            addr: EndpointAddr::new(me.public()),
            name: "Alpha".into(),
            kind: DeviceKind::Phone,
        }
    }

    /// An exchange up to the handover: both sides, and every message so far.
    fn exchange(a: &SecretKey, b: &SecretKey) -> (Initiator, Responder, [Vec<u8>; 3]) {
        let opening = Opening::new(Intent::Handover);
        let open = opening.message();
        let (opened, session) = Responder::open(b, &open, card()).unwrap();
        let (id, responder) = session.unwrap();
        let (mut initiator, _) = opening.opened(&opened).unwrap().unwrap();
        assert_eq!(initiator.peer, b.public());
        let message = initiator.hand_over(a, &handover(a)).unwrap();
        assert_eq!(session_of(&message), Some(id));
        (initiator, responder, [open, opened, message])
    }

    fn contains(haystack: &[u8], needle: &[u8]) -> bool {
        haystack.windows(needle.len()).any(|w| w == needle)
    }

    #[test]
    fn the_intended_device_reads_the_credentials_and_its_answer_comes_back() {
        let (a, b) = (SecretKey::generate(), SecretKey::generate());
        let (initiator, responder, [_, _, message]) = exchange(&a, &b);
        let (from, got, answering) = responder.accept(b.public(), &message).unwrap();
        assert_eq!(from, a.public());
        assert_eq!(got.wifi.ssid, "AndroidShare_1");
        assert_eq!(got.wifi.password.as_deref(), Some("correct horse"));
        let answer = answering.answer(Answer::Joined).unwrap();
        assert_eq!(initiator.answer(&answer).unwrap(), Some(Answer::Joined));
    }

    /// The bytes Waft 0.19 sends: phones on different versions must still read
    /// each other.
    #[test]
    fn the_bytes_stay_what_released_versions_send() {
        let hex = |bytes: &[u8]| data_encoding::HEXLOWER.encode(bytes);
        let [a, b] = [1, 2].map(|n| SecretKey::from_bytes(&[n; 32]));
        let (secret_i, secret_r) = ([3; 32], [4; 32]);
        let [eph_i, eph_r] =
            [secret_i, secret_r].map(|s| MontgomeryPoint::mul_base_clamped(s).to_bytes());
        let marked = mark(&a, b.public(), a.public(), &eph_i, &[5; 8]);
        assert_eq!(hex(&marked), "798fc21e9a62e3cecddb8d2fa7ee634d");

        let open = [[VERSION, OPEN, Intent::Handover as u8].as_slice(), &eph_i].concat();
        assert_eq!(
            hex(&open),
            "0101015dfedd3b6bd47f6fa28ee15d969d5bb0ea53774d488bdaf9df1c6e0124b3ef22"
        );

        let mut channel = Channel {
            shared: agree(secret_r, &eph_i).unwrap(),
            eph_i,
            eph_r,
            said: open.clone(),
        };
        let plain = channel.sign(&b, OPENED, None, &serde_json::to_vec(&card()).unwrap());
        let head = [[VERSION, OPENED].as_slice(), &eph_r].concat();
        let opened = channel.seal(OPENED, &head, &plain).unwrap();
        assert_eq!(
            hex(&opened),
            "\
             0102ac01b2209e86354fb853237b5de0f4fab13c7fcbf433a61c019369617fecf10be7ce1bd2b26169fb\
             f4d06c33c6b562344b8842793cda1b473be7afa448a92551dbe09473e5af306a619e7bd584d777fb8f3d\
             af7c304568065ab0b7c8a256a6a68e865d19ec9dd3aaef3ff22875b82b471991d8c78a2deeecfacc6cb1\
             547a38e49e2fef74cd34a087044b969863aabd161de86e2fe4a8470011ae3beae358c9a28d1505c660ce\
             3ae4420d863bc5e3bd"
        );

        let opening = Opening {
            secret: secret_i,
            eph: eph_i,
            message: open,
        };
        let (mut initiator, _) = opening.opened(&opened).unwrap().unwrap();
        let message = initiator.hand_over(&a, &handover(&a)).unwrap();
        assert_eq!(
            hex(&message),
            "\
             0103ac01b2209e86354fb853237b5de0f4fab13c7fcbf433a61c019369617fecf10b467fa27697841907\
             62dc02fe90883608f712ff68e081ada328765d26fc4606e203cc42218f890bfa03aff6ffae0fbaa453a8\
             5c2c5375d27a0d9bb4081de5e86ed667a1487341d0470f32690c2fec3ab331b91c89ded45dc7762f5bbc\
             116662489ffb3e3422fbf9b247bd62e0bb04849e6a7562eda7882427632f54b7ead4230416f4117c29d7\
             97d2323e010cb11b979646aedd728f9e08eaa9680da737d68df6e5e400fc484893051d2caa98c0ab9f08\
             66f5c65620857571bb34c21c36c8248ef5bc6923a4080b529559cd4d3e44f336f8147e4fce1dedbe09be\
             216e2c90cf2f7132cf4965839a606890ef7965eaeb411ab5c396e3ddde17660ef18a3635ff848289b7bf\
             8dec81522359bb901f3932df60666f79124ab7f8869c9664cec76e5c39c870e981ef12b17c6e0d6b9aa4\
             7badff3ed1f44b7d5c4a"
        );

        let (_, _, answering) = Responder(channel).accept(b.public(), &message).unwrap();
        let answer = answering.answer(Answer::Joined).unwrap();
        assert_eq!(
            hex(&answer),
            "010451ba10ee9ad1c833fa2a0f9f02b3b817c05573f7bd1c1036"
        );
        assert_eq!(initiator.answer(&answer).unwrap(), Some(Answer::Joined));
    }

    #[test]
    fn a_probe_carries_only_the_name_and_kind_and_opens_no_session() {
        let opening = Opening::new(Intent::Probe);
        let (opened, session) =
            Responder::open(&SecretKey::generate(), &opening.message(), card()).unwrap();
        assert!(session.is_none());
        assert_eq!(opening.opened(&opened).unwrap().unwrap().1, card());
    }

    /// Someone who records everything sees no name, id or credentials, and
    /// both device keys, stolen later, don't help: they only sign.
    #[test]
    fn an_eavesdropper_learns_nothing() {
        let (a, b) = (SecretKey::generate(), SecretKey::generate());
        let (_, _, messages) = exchange(&a, &b);
        for message in &messages {
            for secret in [
                b"AndroidShare_1".as_slice(),
                b"correct horse",
                b"Alpha",
                b"Bravo",
                a.public().as_bytes(),
                b.public().as_bytes(),
            ] {
                assert!(!contains(message, secret));
            }
        }
        let eph_i: [u8; 32] = messages[0][3..].try_into().unwrap();
        let eph_r: [u8; 32] = messages[1][2..34].try_into().unwrap();
        for key in [&a, &b] {
            for theirs in [&eph_i, &eph_r] {
                let mut channel = Channel {
                    shared: agree(key.as_signing_key().to_scalar_bytes(), theirs).unwrap(),
                    eph_i,
                    eph_r,
                    said: messages[..2].concat(),
                };
                assert!(channel.open(HANDOVER, 34, &messages[2]).is_err());
            }
        }
    }

    /// A device that isn't the one meant can neither read the handover nor
    /// answer for it.
    #[test]
    fn another_device_cannot_read_or_answer_a_handover() {
        let [a, b, mallory] = [(); 3].map(|()| SecretKey::generate());
        let (initiator, _, [open, _, message]) = exchange(&a, &b);
        let (_, session) = Responder::open(&mallory, &open, card()).unwrap();
        let (_, theirs) = session.unwrap();
        assert!(theirs.accept(mallory.public(), &message).is_err());

        // An answer from an exchange of Mallory's own is none to this one.
        let (_, other, [_, _, message]) = exchange(&a, &mallory);
        let (_, _, answering) = other.accept(mallory.public(), &message).unwrap();
        let forged = answering.answer(Answer::Joined).unwrap();
        assert!(initiator.answer(&forged).is_err());
    }

    /// Mallory answers with a signature of its own under Bravo's id.
    #[test]
    fn a_device_cannot_claim_anothers_key() {
        let [b, mallory] = [(); 2].map(|()| SecretKey::generate());
        let opening = Opening::new(Intent::Probe);
        let secret = random_bytes();
        let eph_r = MontgomeryPoint::mul_base_clamped(secret).to_bytes();
        let mut channel = Channel {
            shared: agree(secret, &opening.eph).unwrap(),
            eph_i: opening.eph,
            eph_r,
            said: opening.message(),
        };
        let mut plain = channel.sign(
            &mallory,
            OPENED,
            None,
            &serde_json::to_vec(&card()).unwrap(),
        );
        plain[..32].copy_from_slice(b.public().as_bytes());
        let head = [[VERSION, OPENED].as_slice(), &eph_r].concat();
        let message = channel.seal(OPENED, &head, &plain).unwrap();
        assert!(opening.opened(&message).is_err());
    }

    /// Mallory, sent a handover, passes it on to Bravo as Alpha's.
    #[test]
    fn a_handover_cannot_be_passed_on() {
        let [a, b, mallory] = [(); 3].map(|()| SecretKey::generate());
        let (_, theirs, [_, _, message]) = exchange(&a, &mallory);
        let mut channel = theirs.0;
        let plain = channel.open(HANDOVER, 34, &message).unwrap();

        let opening = Opening::new(Intent::Handover);
        let (opened, session) = Responder::open(&b, &opening.message(), card()).unwrap();
        let (mut relay, _) = opening.opened(&opened).unwrap().unwrap();
        let head = [[VERSION, HANDOVER].as_slice(), &relay.channel.eph_r].concat();
        let passed = relay.channel.seal(HANDOVER, &head, &plain).unwrap();
        assert!(session.unwrap().1.accept(b.public(), &passed).is_err());
    }

    #[test]
    fn every_changed_byte_is_noticed() {
        let (a, b) = (SecretKey::generate(), SecretKey::generate());
        let opening = Opening::new(Intent::Handover);
        let (opened, _) = Responder::open(&b, &opening.message(), card()).unwrap();
        for i in 0..opened.len() {
            let mut changed = opened.clone();
            changed[i] ^= 1;
            let again = Opening {
                message: opening.message(),
                ..opening
            };
            assert!(again.opened(&changed).is_err(), "opened, byte {i}");
        }
        let (_, responder, [_, _, message]) = exchange(&a, &b);
        for i in 0..message.len() {
            let mut changed = message.clone();
            changed[i] ^= 1;
            let again = Responder(Channel {
                said: responder.0.said.clone(),
                ..responder.0
            });
            assert!(
                again.accept(b.public(), &changed).is_err(),
                "handover, byte {i}"
            );
        }
    }

    #[test]
    fn a_replayed_message_fits_no_other_exchange() {
        let (a, b) = (SecretKey::generate(), SecretKey::generate());
        let (_, _, [_, opened, message]) = exchange(&a, &b);
        assert!(Opening::new(Intent::Handover).opened(&opened).is_err());
        let (_, later, _) = exchange(&a, &b);
        assert!(later.accept(b.public(), &message).is_err());
    }

    #[test]
    fn only_the_contact_meant_recognises_an_open() {
        let [a, b, c, stranger] = [(); 4].map(|()| SecretKey::generate());
        let (hint, later) = ([1; 8], [2; 8]);
        let knows = |me: &SecretKey, open: &[u8], hint| {
            let all = [a.public(), b.public(), c.public()];
            contact_in(open, me, &all, hint).map(|(by, _)| by)
        };
        let opening = Opening::new(Intent::Probe).marked(&a, &[c.public(), b.public()], Some(hint));
        let open = opening.message();
        assert_eq!(knows(&b, &open, &hint), Some(a.public()));
        assert_eq!(knows(&c, &open, &hint), Some(a.public()));
        assert_eq!(knows(&stranger, &open, &hint), None);
        assert_eq!(knows(&b, &open, &later), None, "said under an earlier hint");
        assert_eq!(knows(&a, &open, &hint), None, "sent back to its sender");
        assert_eq!(contact_in(&open, &b, &[c.public()], &hint), None);
        // It still opens an exchange.
        let (opened, _) = Responder::open(&b, &open, card()).unwrap();
        assert!(opening.opened(&opened).unwrap().is_some());

        // Nothing in it stays the same, names its sender, or counts Contacts.
        let again = Opening::new(Intent::Probe)
            .marked(&a, &[], Some(hint))
            .message();
        assert_eq!(again.len(), open.len());
        for mark in open[35..].as_chunks::<MARK>().0 {
            assert!(!contains(&again[35..], mark));
        }
        for id in [a.public(), b.public()] {
            assert!(!contains(&open, id.as_bytes()));
        }
        for cut in 0..open.len() {
            contact_in(&open[..cut], &b, &[a.public()], &hint);
        }
    }

    #[test]
    fn a_hostile_card_is_cleaned() {
        let body = |name: &str| {
            serde_json::json!({
                "name": name, "kind": "hovercraft", "photo": "data:image/svg+xml;base64,PHN2Zy8+",
            })
            .to_string()
        };
        let card = read_card(body("Eve\u{202e}\n").as_bytes()).unwrap();
        assert_eq!(card.name, "Eve");
        assert_eq!(card.kind, DeviceKind::Computer);
        assert_eq!(
            serde_json::to_value(card)
                .unwrap()
                .as_object()
                .unwrap()
                .len(),
            2
        );
        assert_eq!(read_card(body("").as_bytes()).unwrap().name, "Device");
        for cut in [b"".as_slice(), b"\0", b"\xff\xff{}", b"{}"] {
            assert!(read_card(cut).is_err());
        }
    }
}
