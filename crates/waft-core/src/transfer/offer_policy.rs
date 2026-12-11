//! What an incoming offer is and how it is treated (#485): who sent it,
//! whether it is refused, and whether it is asked about, taken unasked, or
//! saved where an approved Drop folder says. Each decision is made from plain
//! facts by a function the tests run without a network, and applied by the
//! [`Inner`] method beside it, which gathers those facts. The offer handler in
//! `transfer.rs` keeps the protocol: framing, the offer's slot, the listing
//! fetch and the replies.

use iroh::EndpointId;

use super::{Consent, OfferSender, OfferSlot, ReceiveSink, SaveFolderMissing};
use crate::Inner;
use crate::contacts::{Contact, ContactId, ContactKind};
use crate::event::CoreEvent;
use crate::settings::Discoverability;
use crate::wire::{DropTag, OfferMsg};

/// Who the device offering is to this one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Peer {
    Blocked,
    Contact,
    /// Not a contact, but listed in Nearby while this device is visible to everyone.
    Listed,
    Stranger,
}

/// The request link an offer names, if any (#140).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Link {
    None,
    Open,
    /// It named one that closed or expired.
    Stale,
}

/// The device a held offer says it was for (ADR 0013, decision 8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ForDevice {
    /// This one, or none named.
    Me,
    /// Another of my devices, by its name now.
    Other(String),
    /// Anything else: not mine, this one named outright, or no name known.
    Foreign,
}

/// What a held offer's sealed header says of who signed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Signer {
    /// Not a held offer.
    NotHeld,
    /// Held with no header, or one that doesn't open or names another root.
    Unreadable,
    /// Sealed before headers named their recipients (#352, #377).
    Outdated,
    Blocked,
    Contact,
    Stranger,
}

/// What an offer looks like before its listing is fetched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Facts {
    pub peer: Peer,
    pub held: bool,
    pub link: Link,
    pub for_device: ForDevice,
    pub signer: Signer,
}

/// Who an offer that passed [`gate`] is from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum From {
    Contact,
    /// A device that isn't a contact: listed in Nearby, or sent with a link.
    Nearby,
    /// A held send: the contact who signed its header.
    Signer,
}

/// Whether an offer is considered at all, decided before anything answers
/// from or marks what this device received (#483).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Gate {
    Refused,
    /// A stranger's offer named a request link that stopped working.
    LinkExpired,
    /// A held send sealed by an older version: a version mismatch, not a "no".
    Outdated,
    Open {
        from: From,
        /// A stranger sent it with an open request link: taken without asking.
        requested: bool,
        /// Offered here instead of another of my devices, by its name.
        instead_of: Option<String>,
    },
}

/// Decides whether an offer is considered. Contacts may offer; a stranger
/// only while listed in Nearby and visible, or with an open request link; a
/// held send only when a contact signed it, for this device or another of mine.
pub(super) fn gate(f: &Facts) -> Gate {
    let contact = matches!(f.peer, Peer::Contact | Peer::Blocked);
    if !f.held && f.link == Link::Stale && !contact {
        return Gate::LinkExpired;
    }
    if f.held && f.signer == Signer::Outdated {
        return Gate::Outdated;
    }
    if f.peer == Peer::Blocked {
        return Gate::Refused;
    }
    let instead_of = match (&f.for_device, f.held) {
        (ForDevice::Me, _) => None,
        (ForDevice::Other(name), true) => Some(name.clone()),
        _ => return Gate::Refused,
    };
    let requested = !f.held && f.link == Link::Open && !contact;
    let from = match f.peer {
        _ if f.held && f.signer == Signer::Contact => From::Signer,
        _ if f.held => return Gate::Refused,
        Peer::Contact => From::Contact,
        Peer::Listed => From::Nearby,
        Peer::Stranger if requested => From::Nearby,
        Peer::Stranger | Peer::Blocked => return Gate::Refused,
    };
    Gate::Open {
        from,
        requested,
        instead_of,
    }
}

/// Whether a direct offer's sealed header may stand: it must be the sender's
/// own. A held send's signer was checked by [`gate`].
pub(super) fn sealed_by_sender(from: From, sealed_by_peer: Option<bool>) -> bool {
    from == From::Signer || sealed_by_peer != Some(false)
}

/// A Drop folder a sender named with its offer (#159).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DropFolder {
    None,
    /// This device said yes to it before.
    Approved,
    /// Never answered, or paused by a "no": asked again.
    Unapproved,
}

/// What decides how an offer that passed [`gate`] is treated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Rules {
    /// The contact it is from, by kind; `None` for a stranger.
    pub contact: Option<ContactKind>,
    pub requested: bool,
    pub auto_accept_from_my_devices: bool,
    pub instead_of: bool,
    pub drop_folder: DropFolder,
    /// A place is free among the receives from request links taken unasked.
    pub auto_slot_free: bool,
}

/// How an offer is treated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Treatment {
    /// Into the place an approved Drop folder chose, unasked.
    DropFolder,
    /// Into the default place, unasked.
    Auto,
    /// Asked; `approving` when the answer also approves a Drop folder.
    Ask { approving: bool },
}

/// Only my own devices skip the question (#308), as on AirDrop and Quick
/// Share, and a stranger with an open request link while few such receives
/// run (#483). An approved Drop folder wins; taking another device's send is
/// always asked.
pub(super) fn treat(r: &Rules) -> Treatment {
    // A sender names its Drop folder only as a contact.
    let drop_folder = match r.contact {
        Some(_) => r.drop_folder,
        None => DropFolder::None,
    };
    if drop_folder == DropFolder::Approved {
        return Treatment::DropFolder;
    }
    // My device skips the question even about a Drop folder not yet approved.
    let mine = r.contact == Some(ContactKind::MyDevice) && r.auto_accept_from_my_devices;
    let link = r.requested && r.contact.is_none() && r.auto_slot_free;
    if (mine || link) && !r.instead_of {
        return Treatment::Auto;
    }
    Treatment::Ask {
        approving: drop_folder == DropFolder::Unapproved,
    }
}

/// What a held offer hears when this device already has it or is taking it
/// now (ADR 0013, decision 7), from [`super::held_receive::HeldReceives::begin`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HeldAnswer {
    /// "Done", with its receipt.
    AlreadyHere,
    /// "Not now".
    Busy,
}

pub(super) fn held_answer(state: Option<bool>) -> Option<HeldAnswer> {
    state.map(|had| match had {
        true => HeldAnswer::AlreadyHere,
        false => HeldAnswer::Busy,
    })
}

/// The contact's own save folder a receive into `sink` checks for: only in
/// place of the normal one, never over the place a Drop folder chose.
pub(super) fn contact_folder<'a>(
    sink: &ReceiveSink,
    drop_folder: bool,
    save_dir: Option<&'a str>,
) -> Option<&'a str> {
    save_dir.filter(|_| !drop_folder && matches!(sink, ReceiveSink::DownloadDir))
}

/// Where a receive into `sink` saves, given the contact `folder` and whether
/// it is `available`, and whether to say it is missing: a folder that's gone
/// (deleted, unplugged, its Android grant revoked) falls back to `sink`,
/// never a lost receive.
pub(super) fn save_in(
    sink: ReceiveSink,
    folder: Option<&str>,
    available: bool,
) -> (ReceiveSink, bool) {
    match folder {
        Some(path) if available => (ReceiveSink::Directory { path: path.into() }, false),
        Some(_) => (sink, true),
        None => (sink, false),
    }
}

impl Inner {
    /// Gathers the facts about `offer` from `peer` and decides with [`gate`].
    pub(super) fn gate_offer(&self, peer: EndpointId, offer: &OfferMsg) -> Gate {
        let contact = |id: &EndpointId| self.contacts.get(&ContactId(id.to_string()));
        let visible = self.settings.get().discoverability == Discoverability::Everyone;
        let peer_is = match contact(&peer) {
            Some(c) if c.blocked => Peer::Blocked,
            Some(_) => Peer::Contact,
            None if visible && self.nearby.lists(peer) => Peer::Listed,
            None => Peer::Stranger,
        };
        let link = match offer.request.as_deref() {
            _ if offer.held => Link::None,
            None => Link::None,
            Some(t) if self.transfers.request_open(t) => Link::Open,
            Some(_) => Link::Stale,
        };
        let me = self.node.device_id();
        let for_device = match &offer.for_device {
            None => ForDevice::Me,
            Some(t) if *t != me && self.group.is_member(t) => {
                // Its name now; the group keeps the one it joined with.
                let name = match self.contacts.get(&ContactId(t.clone())) {
                    Some(c) => Some(c.name),
                    None => (self.group.entries().into_iter())
                        .find(|e| e.id == *t)
                        .map(|e| e.name),
                };
                name.map_or(ForDevice::Foreign, ForDevice::Other)
            }
            Some(_) => ForDevice::Foreign,
        };
        let secret = self.node.endpoint.secret_key();
        let signer = match offer.sealed.as_deref() {
            _ if !offer.held => Signer::NotHeld,
            None => Signer::Unreadable,
            Some(sealed) => match crate::seal::open(secret, sealed) {
                Err(e) if crate::seal::outdated(&e) => Signer::Outdated,
                Err(_) => Signer::Unreadable,
                Ok(o) if offer.root.parse().ok() != Some(o.root) => Signer::Unreadable,
                Ok(o) => match contact(&o.sender) {
                    Some(c) if c.blocked => Signer::Blocked,
                    Some(_) => Signer::Contact,
                    None => Signer::Stranger,
                },
            },
        };
        gate(&Facts {
            peer: peer_is,
            held: offer.held,
            link,
            for_device,
            signer,
        })
    }

    /// Where a receive from `contact` saves, by [`contact_folder`] and
    /// [`save_in`]; a missing folder is said.
    pub(super) async fn sender_sink(
        &self,
        contact: Option<&Contact>,
        sink: ReceiveSink,
        drop_folder: bool,
    ) -> ReceiveSink {
        let save_dir = contact.and_then(|c| c.save_dir.as_deref());
        let folder = contact_folder(&sink, drop_folder, save_dir);
        let available = match folder {
            Some(folder) => self.folder_available(folder).await,
            None => false,
        };
        let (sink, missing) = save_in(sink, folder, available);
        if let (true, Some(contact)) = (missing, contact) {
            log::warn!("a contact's save folder is missing; saving to the normal one");
            self.events
                .emit(CoreEvent::SaveFolderMissing(SaveFolderMissing {
                    contact: contact.id.clone(),
                    name: contact.name.clone(),
                }));
        }
        sink
    }

    /// Decides with [`treat`] how an offer is treated, and makes its consent:
    /// `slot` holds the offer's place until it waits for an answer, and the
    /// returned place among unasked link receives is held until it ends.
    /// The `DropTag` returned is the one its answer approves.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn consent<'a>(
        &'a self,
        slot: OfferSlot<'a>,
        contact: Option<&Contact>,
        requested: bool,
        tag: Option<DropTag>,
        sender: Option<OfferSender>,
        instead_of: Option<String>,
    ) -> (Consent<'a>, Option<DropTag>, Option<super::AutoSlot<'a>>) {
        let tag = tag.filter(|_| contact.is_some());
        let approved: Option<ReceiveSink> =
            (tag.as_ref()).and_then(|t| self.accepted_drop_folder(contact?, t));
        // Few at once from request links: more are asked about (#483).
        let auto_slot = requested.then(|| self.transfers.auto_slot()).flatten();
        let rules = Rules {
            contact: contact.map(|c| c.kind),
            requested,
            auto_accept_from_my_devices: self.settings.get().auto_accept_from_my_devices,
            instead_of: instead_of.is_some(),
            drop_folder: match (&tag, &approved) {
                (None, _) => DropFolder::None,
                (Some(_), Some(_)) => DropFolder::Approved,
                (Some(_), None) => DropFolder::Unapproved,
            },
            auto_slot_free: auto_slot.is_some(),
        };
        match treat(&rules) {
            Treatment::DropFolder => {
                drop(slot);
                let sink = approved.expect("an approved Drop folder has its place");
                (Consent::Given(sink), None, None)
            }
            Treatment::Auto => (Consent::Auto(slot), None, auto_slot),
            Treatment::Ask { approving } => {
                let consent = Consent::Ask {
                    slot,
                    sender,
                    instead_of,
                    drop_folder: tag.as_ref().map(|t| t.name.clone()),
                };
                (consent, tag.filter(|_| approving), None)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(peer: Peer) -> Facts {
        Facts {
            peer,
            held: false,
            link: Link::None,
            for_device: ForDevice::Me,
            signer: Signer::NotHeld,
        }
    }

    fn held(peer: Peer, signer: Signer, for_device: ForDevice) -> Facts {
        Facts {
            peer,
            held: true,
            link: Link::None,
            for_device,
            signer,
        }
    }

    fn open(from: From, requested: bool, instead_of: Option<&str>) -> Gate {
        Gate::Open {
            from,
            requested,
            instead_of: instead_of.map(str::to_owned),
        }
    }

    #[test]
    fn who_may_offer_directly() {
        assert_eq!(
            gate(&facts(Peer::Contact)),
            open(From::Contact, false, None)
        );
        assert_eq!(gate(&facts(Peer::Listed)), open(From::Nearby, false, None));
        assert_eq!(gate(&facts(Peer::Stranger)), Gate::Refused);
        assert_eq!(gate(&facts(Peer::Blocked)), Gate::Refused);
        // A direct offer can't name another device.
        let other = ForDevice::Other("Phone".into());
        for f in [ForDevice::Foreign, other] {
            let f = Facts {
                for_device: f,
                ..facts(Peer::Contact)
            };
            assert_eq!(gate(&f), Gate::Refused);
        }
    }

    #[test]
    fn request_links() {
        let with = |peer, link| Facts {
            link,
            ..facts(peer)
        };
        let stranger = gate(&with(Peer::Stranger, Link::Open));
        assert_eq!(stranger, open(From::Nearby, true, None));
        let listed = gate(&with(Peer::Listed, Link::Open));
        assert_eq!(listed, open(From::Nearby, true, None));
        // A contact's own rules win over the link's.
        let contact = gate(&with(Peer::Contact, Link::Open));
        assert_eq!(contact, open(From::Contact, false, None));
        assert_eq!(gate(&with(Peer::Stranger, Link::Stale)), Gate::LinkExpired);
        assert_eq!(gate(&with(Peer::Listed, Link::Stale)), Gate::LinkExpired);
        // A contact isn't told about a stale link: it may offer anyway.
        let contact = gate(&with(Peer::Contact, Link::Stale));
        assert_eq!(contact, open(From::Contact, false, None));
        assert_eq!(gate(&with(Peer::Blocked, Link::Stale)), Gate::Refused);
        assert_eq!(gate(&with(Peer::Blocked, Link::Open)), Gate::Refused);
    }

    /// A held offer is the signer's: any holder may carry one a contact
    /// signed, for this device or another of mine, and nobody else's (#483).
    #[test]
    fn held_offers() {
        let phone = || ForDevice::Other("Phone".into());
        for peer in [Peer::Stranger, Peer::Listed, Peer::Contact] {
            let mine = gate(&held(peer, Signer::Contact, ForDevice::Me));
            assert_eq!(mine, open(From::Signer, false, None), "{peer:?}");
            let instead = gate(&held(peer, Signer::Contact, phone()));
            assert_eq!(instead, open(From::Signer, false, Some("Phone")));
            let foreign = held(peer, Signer::Contact, ForDevice::Foreign);
            assert_eq!(gate(&foreign), Gate::Refused);
            for signer in [Signer::Unreadable, Signer::Blocked, Signer::Stranger] {
                let f = held(peer, signer, ForDevice::Me);
                assert_eq!(gate(&f), Gate::Refused, "{peer:?} {signer:?}");
            }
            let outdated = held(peer, Signer::Outdated, ForDevice::Me);
            assert_eq!(gate(&outdated), Gate::Outdated);
        }
        // A blocked holder carries nothing, even a contact's send.
        let blocked = held(Peer::Blocked, Signer::Contact, ForDevice::Me);
        assert_eq!(gate(&blocked), Gate::Refused);
        // A held offer never counts as asked for by a link.
        let linked = Facts {
            link: Link::Open,
            ..held(Peer::Stranger, Signer::Contact, ForDevice::Me)
        };
        assert_eq!(gate(&linked), open(From::Signer, false, None));
    }

    #[test]
    fn a_direct_sealed_send_must_be_the_senders_own() {
        assert!(sealed_by_sender(From::Contact, None));
        assert!(sealed_by_sender(From::Contact, Some(true)));
        assert!(!sealed_by_sender(From::Contact, Some(false)));
        assert!(!sealed_by_sender(From::Nearby, Some(false)));
        assert!(sealed_by_sender(From::Signer, Some(false)));
    }

    fn rules(contact: Option<ContactKind>) -> Rules {
        Rules {
            contact,
            requested: false,
            auto_accept_from_my_devices: true,
            instead_of: false,
            drop_folder: DropFolder::None,
            auto_slot_free: true,
        }
    }

    const ASK: Treatment = Treatment::Ask { approving: false };

    #[test]
    fn who_is_asked() {
        let mine = Some(ContactKind::MyDevice);
        let person = Some(ContactKind::Person);
        assert_eq!(treat(&rules(mine)), Treatment::Auto);
        let off = Rules {
            auto_accept_from_my_devices: false,
            ..rules(mine)
        };
        assert_eq!(treat(&off), ASK);
        assert_eq!(treat(&rules(person)), ASK);
        assert_eq!(treat(&rules(None)), ASK);
        // Taking another device's send is always asked.
        let instead = Rules {
            instead_of: true,
            ..rules(mine)
        };
        assert_eq!(treat(&instead), ASK);
    }

    #[test]
    fn request_link_receives() {
        let link = Rules {
            requested: true,
            ..rules(None)
        };
        assert_eq!(treat(&link), Treatment::Auto);
        let busy = Rules {
            auto_slot_free: false,
            ..link
        };
        assert_eq!(treat(&busy), ASK, "past the cap it asks (#483)");
    }

    #[test]
    fn a_contacts_save_folder_replaces_only_the_normal_one() {
        let normal = ReceiveSink::DownloadDir;
        let picked = ReceiveSink::Directory {
            path: "/picked".into(),
        };
        let dir = Some("/from-b");
        assert_eq!(contact_folder(&normal, false, dir), dir);
        assert_eq!(
            contact_folder(&normal, true, dir),
            None,
            "a Drop folder's place wins"
        );
        assert_eq!(
            contact_folder(&picked, false, dir),
            None,
            "a chosen place wins"
        );
        assert_eq!(contact_folder(&normal, false, None), None);
    }

    #[test]
    fn a_missing_contact_folder_falls_back_and_says_so() {
        let normal = ReceiveSink::DownloadDir;
        let there = ReceiveSink::Directory {
            path: "/from-b".into(),
        };
        assert_eq!(
            save_in(normal.clone(), Some("/from-b"), true),
            (there, false)
        );
        assert_eq!(
            save_in(normal.clone(), Some("/from-b"), false),
            (normal.clone(), true)
        );
        assert_eq!(save_in(normal.clone(), None, false), (normal, false));
    }

    #[test]
    fn drop_folders() {
        let person = Some(ContactKind::Person);
        let with = |contact, drop_folder| Rules {
            drop_folder,
            ..rules(contact)
        };
        let approved = treat(&with(person, DropFolder::Approved));
        assert_eq!(approved, Treatment::DropFolder);
        let unapproved = treat(&with(person, DropFolder::Unapproved));
        assert_eq!(unapproved, Treatment::Ask { approving: true });
        // An approved folder wins even over another device's send.
        let instead = Rules {
            instead_of: true,
            ..with(person, DropFolder::Approved)
        };
        assert_eq!(treat(&instead), Treatment::DropFolder);
        // Only a contact names one.
        assert_eq!(treat(&with(None, DropFolder::Approved)), ASK);
        assert_eq!(treat(&with(None, DropFolder::Unapproved)), ASK);
        // My device's sends skip the question, even with an unapproved folder.
        let mine = treat(&with(Some(ContactKind::MyDevice), DropFolder::Unapproved));
        assert_eq!(mine, Treatment::Auto);
    }

    #[test]
    fn a_held_send_already_here_or_coming() {
        assert_eq!(held_answer(None), None);
        assert_eq!(held_answer(Some(true)), Some(HeldAnswer::AlreadyHere));
        assert_eq!(held_answer(Some(false)), Some(HeldAnswer::Busy));
    }
}
