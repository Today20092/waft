//! Each of My devices has its own face, and any of them can change it (ADR 0017).
//!
//! Every member keeps every member's face and when it last changed, so a change
//! reaches a device that was off through whichever member it meets first. A
//! group can wear one shared face instead: that is one more look, and it stands
//! for every device whose own face is older, also after sharing is turned off.

use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::contacts::{ContactId, ContactKind};
use crate::error::{CoreError, Result};
use crate::history::{now_ms, peer_ms};
use crate::my_devices::MAX_DEVICES;
use crate::my_devices::x_waft::Request;
use crate::platform::{Storage, load_json, lock, save_json};
use crate::settings::{MAX_FACE_BYTES, Settings, SettingsPatch};
use crate::synced::Synced;
use crate::waft_profile::FACES_PROTOCOL;
use crate::{Inner, net, text};

const KEY: &str = "faces";

/// The recipe that says a person chose the plain device icon: unlike no
/// recipe and no photo, it gets no animal at the next start.
pub(crate) const ICON: &str = "device";

macro_rules! animal {
    ($name:literal) => {
        include_bytes!(concat!("../../../src/assets/waftlings/", $name, ".webp"))
    };
}

/// The pictures of the picker (#671), so a default is the same data URL.
const ANIMALS: [&[u8]; 48] = [
    animal!("alpaca"),
    animal!("axolotl"),
    animal!("bear"),
    animal!("bee"),
    animal!("butterfly"),
    animal!("capybara"),
    animal!("cat"),
    animal!("cow"),
    animal!("deer"),
    animal!("dog"),
    animal!("dolphin"),
    animal!("duck"),
    animal!("elephant"),
    animal!("flamingo"),
    animal!("fox"),
    animal!("frog"),
    animal!("giraffe"),
    animal!("gorilla"),
    animal!("hedgehog"),
    animal!("hippopotamus"),
    animal!("koala"),
    animal!("ladybug"),
    animal!("lemur"),
    animal!("lion"),
    animal!("meerkat"),
    animal!("monkey"),
    animal!("octopus"),
    animal!("orca"),
    animal!("otter"),
    animal!("owl"),
    animal!("panda"),
    animal!("parrot"),
    animal!("penguin"),
    animal!("pig"),
    animal!("rabbit"),
    animal!("raccoon"),
    animal!("red-panda"),
    animal!("rhino"),
    animal!("seal"),
    animal!("sheep"),
    animal!("sloth"),
    animal!("snail"),
    animal!("tiger"),
    animal!("toucan"),
    animal!("turtle"),
    animal!("walrus"),
    animal!("whale"),
    animal!("zebra"),
];

/// The animal for device `id`: the first from its own place in the list that
/// none of `taken` wears, or its own once all are worn.
fn default_animal(id: &str, taken: &[String]) -> String {
    let url = |i: usize| {
        let picture = data_encoding::BASE64.encode(ANIMALS[i % ANIMALS.len()]);
        format!("data:image/webp;base64,{picture}")
    };
    let hash = iroh_blobs::Hash::new(id);
    let start = usize::from(hash.as_bytes()[0]) % ANIMALS.len();
    (start..start + ANIMALS.len())
        .map(url)
        .find(|u| !taken.contains(u))
        .unwrap_or_else(|| url(start))
}

/// A photo and the Waftling recipe behind it. Orders by when it changed; the
/// rest only makes every device pick the same one of two from one millisecond.
#[derive(Debug, Default, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) struct Look {
    pub at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub photo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub face: Option<String>,
}

impl Look {
    /// A peer's look, if what it says could have been set here.
    fn clean(self) -> Option<Self> {
        let ok = self.photo.as_ref().is_none_or(|p| text::valid_photo(p))
            && self.face.as_ref().is_none_or(|f| f.len() <= MAX_FACE_BYTES);
        ok.then(|| Self {
            at_ms: peer_ms(self.at_ms),
            ..self
        })
    }

    fn wears_same(&self, other: &Self) -> bool {
        (&self.photo, &self.face) == (&other.photo, &other.face)
    }
}

/// The face every device wears while `on`. Turned off it stays, for the
/// devices that haven't picked another since.
#[derive(Debug, Default, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) struct Shared {
    pub look: Look,
    pub on: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Faces {
    /// By device id, in order.
    each: Vec<(String, Look)>,
    shared: Shared,
}

/// When each face last changed, without the pictures.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct FacesDigest {
    each: Vec<(String, u64)>,
    shared_ms: u64,
}

impl Faces {
    fn own(&self, id: &str) -> Option<&Look> {
        self.each.iter().find(|(i, _)| i == id).map(|(_, l)| l)
    }

    fn set(&mut self, id: &str, look: Look) {
        let at = self.each.partition_point(|(i, _)| i.as_str() < id);
        match self.each.get_mut(at) {
            Some((i, l)) if i == id => *l = look,
            _ => self.each.insert(at, (id.into(), look)),
        }
    }

    /// What device `id` wears; `None` until it, or a shared face, is known.
    pub(crate) fn of(&self, id: &str) -> Option<&Look> {
        if self.shared.on {
            return Some(&self.shared.look);
        }
        let own = self.own(id)?;
        Some(if self.shared.look.at_ms > own.at_ms {
            &self.shared.look
        } else {
            own
        })
    }

    /// A time after everything known here, so this change wins.
    fn next_ms(&self, now: u64) -> u64 {
        let last = (self.each.iter().map(|(_, l)| l.at_ms)).fold(self.shared.look.at_ms, u64::max);
        now.max(last.saturating_add(1))
    }

    /// A person picked this look for `id`, or for all while sharing.
    fn wear(&mut self, id: &str, photo: Option<String>, face: Option<String>, now: u64) {
        let look = Look {
            at_ms: self.next_ms(now),
            photo,
            face,
        };
        if self.shared.on {
            self.shared.look = look;
        } else {
            self.set(id, look);
        }
    }

    /// Shares what `me` wears with every device, or stops: each then keeps it
    /// until another is picked for it.
    fn share(&mut self, on: bool, me: &str, now: u64) {
        let at_ms = self.next_ms(now);
        let worn = self.of(me).cloned().unwrap_or_default();
        self.shared = Shared {
            look: Look { at_ms, ..worn },
            on,
        };
    }

    fn digest(&self) -> FacesDigest {
        FacesDigest {
            each: (self.each.iter())
                .map(|(id, l)| (id.clone(), l.at_ms))
                .collect(),
            shared_ms: self.shared.look.at_ms,
        }
    }

    /// What is newer here than in `theirs`, a message per picture: each can
    /// be 256 KB, and a message holds 384 KB.
    fn newer(&self, theirs: &FacesDigest) -> Vec<Synced> {
        let each = (self.each.iter())
            .filter(|(id, l)| {
                let theirs = theirs.each.iter().find(|(i, _)| i == id);
                theirs.is_none_or(|(_, at)| l.at_ms > peer_ms(*at))
            })
            .map(|face| Synced {
                faces: vec![face.clone()],
                ..Synced::default()
            });
        let shared = (self.shared.look.at_ms > peer_ms(theirs.shared_ms)).then(|| Synced {
            shared_face: Some(self.shared.clone()),
            ..Synced::default()
        });
        each.chain(shared).collect()
    }

    /// Takes a member's newer faces.
    fn merge(&mut self, faces: Vec<(String, Look)>, shared: Option<Shared>) {
        for (id, look) in faces.into_iter().take(MAX_DEVICES) {
            let room = self.each.len() < MAX_DEVICES || self.own(&id).is_some();
            if let Some(look) = look.clean()
                && room
                && net::parse_id(&id).is_ok()
                && self.own(&id).is_none_or(|mine| look > *mine)
            {
                self.set(&id, look);
            }
        }
        if let Some(Shared { look, on }) = shared
            && let Some(look) = look.clean()
        {
            self.shared = self.shared.clone().max(Shared { look, on });
        }
    }
}

pub(crate) struct FaceStore {
    storage: Arc<dyn Storage>,
    state: Mutex<Faces>,
    /// Held while contacts and this device follow the faces, so an older
    /// look can't land after a newer one.
    following: Mutex<()>,
}

impl FaceStore {
    pub(crate) fn load(storage: Arc<dyn Storage>) -> Self {
        let state = load_json(storage.as_ref(), KEY);
        Self {
            storage,
            state: Mutex::new(state),
            following: Mutex::new(()),
        }
    }

    pub(crate) fn get(&self) -> Faces {
        lock(&self.state).clone()
    }

    /// Persists an edit; nothing changes if that fails.
    fn edit(&self, f: impl FnOnce(&mut Faces)) -> Result<()> {
        let mut state = lock(&self.state);
        let mut next = state.clone();
        f(&mut next);
        if next != *state {
            save_json(self.storage.as_ref(), KEY, &next)?;
            *state = next;
        }
        Ok(())
    }
}

impl Inner {
    /// In a group whose faces are kept in step.
    fn keeps_faces(&self) -> bool {
        !self.group.entries().is_empty()
    }

    pub(crate) fn faces_digest(&self) -> FacesDigest {
        self.faces.get().digest()
    }

    /// Gives one of my other devices a face (a photo and the recipe behind
    /// it, either empty for none), or all of them while they share one.
    pub(crate) fn set_device_face(
        self: &Arc<Self>,
        id: &ContactId,
        photo: String,
        face: String,
    ) -> Result<()> {
        let contact = self.usable_contact(id)?;
        if contact.kind != ContactKind::MyDevice {
            return Err(CoreError::invalid("this is not one of your devices"));
        }
        if !contact.face_synced {
            return Err(CoreError::invalid(
                "update Waft on that device and connect it once to change its face",
            ));
        }
        let given = |s: String| (!s.is_empty()).then_some(s);
        let (photo, mut face) = (given(photo), given(face));
        if photo.is_none() && face.is_none() {
            face = Some(ICON.into());
        }
        crate::settings::check_look(photo.as_deref(), face.as_deref())?;
        self.change_faces(|f, now| f.wear(&id.0, photo, face, now))
    }

    /// Gives a device with no picture, whose person never chose the icon, an
    /// animal to keep. Call at start, after `follow_faces`.
    pub(crate) fn wear_default_face(self: &Arc<Self>) {
        let settings = self.settings.get();
        if settings.photo.is_some() || settings.face.is_some() {
            return;
        }
        let me = self.node.device_id();
        let taken: Vec<String> = self
            .contacts
            .list()
            .into_iter()
            .filter(|c| c.kind == ContactKind::MyDevice)
            .filter_map(|c| c.photo)
            .collect();
        let animal = default_animal(&me, &taken);
        // Time 0 is just after what is known here: nobody picked this, so a
        // real pick still waiting elsewhere stays newer and wins.
        if self.keeps_faces()
            && let Err(e) = self
                .faces
                .edit(|f| f.wear(&me, Some(animal.clone()), None, 0))
        {
            log::warn!("couldn't save this device's animal: {e}");
            return;
        }
        let patch = SettingsPatch {
            photo: Some(animal),
            ..SettingsPatch::default()
        };
        if let Err(e) = self.settings.patch(patch, self.held.max()) {
            log::warn!("couldn't save this device's animal: {e}");
        }
    }

    /// This device's photo or recipe changed, to what `saved` says: Settings
    /// may already wear an older face again, if a member synced meanwhile.
    pub(crate) fn wore(self: &Arc<Self>, saved: &Settings) -> Result<()> {
        let me = self.node.device_id();
        self.change_faces(|f, now| f.wear(&me, saved.photo.clone(), saved.face.clone(), now))
    }

    /// Turns "Same face on all my devices" on, with this device's, or off.
    pub(crate) fn share_face(self: &Arc<Self>, on: bool) -> Result<()> {
        if on && !self.keeps_faces() {
            return Err(CoreError::invalid("add another of your devices first"));
        }
        let me = self.node.device_id();
        self.change_faces(|f, now| f.share(on, &me, now))
    }

    /// Makes a person's change here, then tells my other devices. One that is
    /// off hears from whichever member it meets first.
    fn change_faces(self: &Arc<Self>, change: impl FnOnce(&mut Faces, u64)) -> Result<()> {
        if !self.keeps_faces() {
            return Ok(());
        }
        let before = self.faces_digest();
        let saved = self.faces.edit(|f| change(f, now_ms()));
        self.follow_faces();
        saved?;
        let faces = self.faces.get();
        for c in self.contacts.list() {
            if c.kind == ContactKind::MyDevice && c.protocol >= FACES_PROTOCOL {
                for synced in faces.newer(&before) {
                    self.send_to(&c.id, Request::Synced(synced));
                }
            }
        }
        Ok(())
    }

    /// Takes a member's newer faces, and answers its digest with newer ones.
    pub(crate) fn on_faces(self: &Arc<Self>, from: &ContactId, synced: &mut Synced) {
        // Older versions send no faces digest and can't read faces.
        let theirs = (synced.digest.as_mut()).and_then(|d| d.faces.take());
        if let Some(theirs) = theirs {
            for news in self.faces.get().newer(&theirs) {
                self.send_to(from, Request::Synced(news));
            }
        }
        let (faces, shared) = (std::mem::take(&mut synced.faces), synced.shared_face.take());
        if faces.is_empty() && shared.is_none() {
            return;
        }
        if let Err(e) = self.faces.edit(|f| f.merge(faces, shared)) {
            log::warn!("couldn't save a face from another of my devices: {e}");
        }
        self.follow_faces();
    }

    /// Makes this device and my other devices' contacts wear what the faces
    /// say. Call after the faces, the group or a member's profile changed.
    pub(crate) fn follow_faces(self: &Arc<Self>) {
        let _following = lock(&self.faces.following);
        let me = self.node.device_id();
        let group = self.group.entries();
        let saved = self.faces.edit(|f| {
            if group.is_empty() {
                // Left the group: this device keeps what it wears.
                *f = Faces::default();
                return;
            }
            f.each
                .retain(|(id, _)| group.iter().all(|e| &e.id != id || e.member));
            if f.own(&me).is_none() {
                // New to the group, or to faces per device: it wears this now.
                let worn = self.settings.get();
                let at_ms = f.shared.look.at_ms.saturating_add(1).max(now_ms());
                let look = Look {
                    at_ms,
                    photo: worn.photo,
                    face: worn.face,
                };
                f.set(&me, look);
            }
        });
        if let Err(e) = saved {
            log::warn!("couldn't save my devices' faces: {e}");
        }
        let faces = self.faces.get();
        for c in self.contacts.list() {
            let look = (faces.of(&c.id.0))
                .filter(|_| c.kind == ContactKind::MyDevice && c.protocol >= FACES_PROTOCOL);
            if look.is_none() && !c.face_synced {
                continue;
            }
            let _ = self.contacts.update(&c.id, |c| {
                c.face_synced = look.is_some();
                c.face = look.and_then(|l| l.face.clone());
                if let Some(look) = look {
                    c.photo = look.photo.clone();
                }
                c.face_waiting = c.face_synced && c.said_photo != photo_hash(c.photo.as_deref());
            });
        }
        self.wear_my_face(&faces, &me);
    }

    fn wear_my_face(self: &Arc<Self>, faces: &Faces, me: &str) {
        let before = self.settings.get();
        let worn = Look {
            at_ms: 0,
            photo: before.photo.clone(),
            face: before.face.clone(),
        };
        // A look with neither is from a version without `ICON`: it removes a
        // picture, but says nothing to a device that has none.
        let bare = |l: &Look| l.photo.is_none() && l.face.is_none();
        let look = faces
            .of(me)
            .filter(|l| !(l.wears_same(&worn) || bare(l) && worn.photo.is_none()));
        if look.is_none() && before.same_face == faces.shared.on {
            return;
        }
        let patch = SettingsPatch {
            photo: look.map(|l| l.photo.clone().unwrap_or_default()),
            face: look.map(|l| {
                let removed = bare(l).then(|| ICON.into());
                l.face.clone().or(removed).unwrap_or_default()
            }),
            same_face: Some(faces.shared.on),
            ..SettingsPatch::default()
        };
        match self.settings.patch(patch, self.held.max()) {
            Ok(now) if now.photo != before.photo => {
                self.announce_to_contacts();
                #[cfg(not(target_family = "wasm"))]
                self.announce_profile();
            }
            Ok(_) => {}
            Err(e) => log::warn!("couldn't wear a face from another of my devices: {e}"),
        }
    }
}

/// Names a photo, to tell whether a device already wears it.
pub(crate) fn photo_hash(photo: Option<&str>) -> Option<String> {
    photo.map(|p| iroh_blobs::Hash::new(p).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &str = "data:image/png;base64,";

    fn key() -> String {
        iroh::SecretKey::generate().public().to_string()
    }

    fn pic(name: &str) -> Option<String> {
        Some(format!("{PNG}{name}"))
    }

    fn worn(f: &Faces, id: &str) -> Option<String> {
        f.of(id).and_then(|l| l.photo.clone())
    }

    /// Two devices that each wear their own face.
    fn two() -> (Faces, String, String) {
        let (phone, laptop) = (key(), key());
        let mut f = Faces::default();
        f.wear(&phone, pic("aaaa"), None, 10);
        f.wear(&laptop, pic("bbbb"), None, 20);
        (f, phone, laptop)
    }

    /// `f` as a peer with nothing would have it.
    fn sent_to(to: &mut Faces, from: &Faces) {
        for s in from.newer(&to.digest()) {
            to.merge(s.faces, s.shared_face);
        }
    }

    #[test]
    fn a_default_animal_is_unused_until_all_are_worn() {
        let id = key();
        let mut taken = Vec::new();
        for _ in 0..ANIMALS.len() {
            let animal = default_animal(&id, &taken);
            assert!(text::valid_photo(&animal) && !taken.contains(&animal));
            taken.push(animal);
        }
        assert_eq!(default_animal(&id, &taken), taken[0]);
    }

    #[test]
    fn each_device_wears_its_own() {
        let (mut f, phone, laptop) = two();
        f.wear(&phone, pic("cccc"), None, 30);
        assert_eq!(worn(&f, &phone), pic("cccc"));
        assert_eq!(worn(&f, &laptop), pic("bbbb"));
        assert_eq!(f.of(&key()), None, "a device nobody heard from");
    }

    #[test]
    fn sharing_covers_all_and_stopping_changes_no_face() {
        let (mut f, phone, laptop) = two();
        f.share(true, &phone, 30);
        assert_eq!(worn(&f, &laptop), pic("aaaa"));
        // Any device's pick is everyone's, also one that joins now.
        f.wear(&laptop, pic("cccc"), None, 40);
        let joined = key();
        f.set(
            &joined,
            Look {
                at_ms: 50,
                ..Look::default()
            },
        );
        for id in [&phone, &laptop, &joined] {
            assert_eq!(worn(&f, id), pic("cccc"));
        }
        f.share(false, &phone, 60);
        for id in [&phone, &laptop, &joined] {
            assert_eq!(worn(&f, id), pic("cccc"));
        }
        f.wear(&phone, None, None, 70);
        assert_eq!(worn(&f, &phone), None);
        assert_eq!(worn(&f, &laptop), pic("cccc"));
        // One that joins after sharing stopped keeps its own.
        let late = key();
        f.wear(&late, pic("dddd"), None, 80);
        assert_eq!(worn(&f, &late), pic("dddd"));
    }

    #[test]
    fn a_change_wins_over_what_it_replaces_even_with_a_slow_clock() {
        let (mut f, phone, laptop) = two();
        f.wear(&phone, pic("cccc"), None, 1);
        assert_eq!(f.own(&phone).unwrap().at_ms, 21);
        f.share(true, &laptop, 1);
        f.share(false, &laptop, 1);
        assert_eq!(worn(&f, &phone), pic("bbbb"));
    }

    #[test]
    fn members_end_up_with_the_newer_change_in_any_order() {
        let (start, phone, laptop) = two();
        let (mut a, mut b) = (start.clone(), start);
        a.wear(&phone, pic("cccc"), None, 30);
        b.wear(&phone, pic("dddd"), None, 31);
        b.share(true, &laptop, 32);
        a.wear(&laptop, pic("eeee"), None, 33);
        let (a0, b0) = (a.clone(), b.clone());
        sent_to(&mut a, &b0);
        sent_to(&mut b, &a0);
        assert_eq!(a, b);
        assert_eq!(a.own(&phone).unwrap().photo, pic("dddd"));
        assert!(a.newer(&b.digest()).is_empty(), "nothing left to say");
        // In one millisecond, both still pick the same one.
        let (mut a, mut b) = (Faces::default(), Faces::default());
        a.wear(&phone, pic("aaaa"), None, 5);
        b.wear(&phone, pic("bbbb"), None, 5);
        let (a0, b0) = (a.clone(), b.clone());
        a.merge(b0.each, None);
        b.merge(a0.each, None);
        assert_eq!(a, b);
    }

    #[test]
    fn a_bad_face_is_dropped() {
        let mut f = Faces::default();
        let look = |photo: &str, face: &str| Look {
            at_ms: u64::MAX,
            photo: Some(photo.into()),
            face: Some(face.into()),
        };
        let (bad_photo, big_face, good) = (key(), key(), key());
        f.merge(
            Vec::from([
                (bad_photo, look("https://example.com/a.png", "{}")),
                (
                    big_face,
                    look(&pic("aaaa").unwrap(), &"x".repeat(MAX_FACE_BYTES + 1)),
                ),
                ("not a key".into(), look(&pic("aaaa").unwrap(), "{}")),
                (good.clone(), look(&pic("aaaa").unwrap(), "{}")),
            ]),
            None,
        );
        assert_eq!(
            f.digest().each.iter().map(|(id, _)| id).collect::<Vec<_>>(),
            [&good]
        );
        assert!(
            f.own(&good).unwrap().at_ms < u64::MAX,
            "a far future stamp is capped"
        );
    }
}
