//! When the holder offers each held send, copies it to another own holder,
//! wakes its device and tells senders (ADR 0013, ADR 0016). Pure and
//! clock-injected: `run_holding` reads the world into a [`Look`], carries out
//! the [`Action`]s and reports each job's end.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use n0_future::time::Instant;

use crate::held::{CopyNotice, HeldFor, HeldSend, Notice};
use crate::outbox::Backoff;

/// After a push wake, a held send is tried again this long after it, inside
/// the couple of minutes the phone stays awake (ADR 0016), then as usual.
const WAKE_FOLLOW_UPS: [Duration; 3] = [
    Duration::from_secs(5),
    Duration::from_secs(15),
    Duration::from_secs(30),
];
/// How long a phone stays awake after a push wake (ADR 0016).
const WAKE_AWAKE: Duration = Duration::from_secs(120);
/// The holder's first wake of a held send's device, a minute after it took
/// the send (the sender woke it just before), doubling to an hour.
const WAKE_FIRST: Duration = if cfg!(test) {
    Duration::from_secs(1)
} else {
    Duration::from_secs(60)
};
const WAKE_MAX: Duration = Duration::from_secs(60 * 60);

/// A held send as the holder sees it now.
pub(crate) struct Held {
    pub send: HeldSend,
    /// Kept beside its sender's direct offer (ADR 0013, "take sends right away").
    pub standby: bool,
    /// Its sender gave a push ID, and its device isn't blocked.
    pub wakeable: bool,
    /// The devices it may go to: its own first, then the recipient's others.
    pub devices: Vec<String>,
}

pub(crate) struct Look {
    pub now_ms: u64,
    pub held: Vec<Held>,
    /// Contacts online and not blocked.
    pub online: Vec<String>,
    /// Every Contact: one not online is known to be offline, and isn't dialled.
    pub contacts: Vec<String>,
    /// My own holders online that may take a copy (#322).
    pub copy_to: Vec<String>,
    pub notices: Vec<Notice>,
    pub copy_notices: Vec<CopyNotice>,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Job {
    Deliver(HeldSend),
    Notice(Notice),
    Copy(HeldSend),
    CopyNotice(CopyNotice),
}

#[derive(Debug, PartialEq)]
pub(crate) enum Action {
    /// Its sender has gone: offer it from now.
    Release(HeldSend),
    /// Push-wake the device it is for.
    Wake(HeldSend),
    /// Run `job` to `device`: report with [`HolderSchedule::ended`].
    Start {
        key: String,
        device: String,
        job: Job,
    },
}

/// How a job ended.
pub(crate) enum Ended {
    Done,
    /// A holder was full or refused a copy: asked again a tick later or once
    /// back online, since a refusal can be a group sync or store move still
    /// under way (#428).
    Refused,
    Failed,
}

pub(crate) struct HolderSchedule {
    tick: Duration,
    /// Jobs running now, by key.
    busy: HashSet<String>,
    /// When each key may be tried again after a failed try: its device coming
    /// online skips the wait.
    retry: Backoff<String>,
    /// When each held send's device may be woken again (ADR 0013, "wake
    /// first, then hold"); a failed offer wakes it once early.
    wakes: Backoff<String>,
    online: Vec<String>,
    /// Holders that refused a copy, by its key and holder, and when.
    skipped: HashMap<(String, String), Instant>,
    /// When each held send's device was last pushed awake, for the follow-ups.
    pushed: HashMap<String, Instant>,
    /// When this schedule first saw each held send: about when it arrived,
    /// or when this holder started (#428, #404).
    arrived: HashMap<(String, String), Instant>,
}

fn deliver_key(id: &str, to: &str) -> String {
    format!("deliver {id} {to}")
}

impl HolderSchedule {
    pub(crate) fn new(tick: Duration) -> Self {
        Self {
            tick,
            busy: HashSet::new(),
            retry: Backoff::new(tick, tick),
            wakes: Backoff::new(WAKE_FIRST, WAKE_MAX),
            online: Vec::new(),
            skipped: HashMap::new(),
            pushed: HashMap::new(),
            arrived: HashMap::new(),
        }
    }

    /// A retry that is due wakes the loop itself, not the next tick (#416).
    pub(crate) fn next(&self, now: Instant) -> Option<Instant> {
        [self.retry.next_after(now), self.wakes.next_after(now)]
            .into_iter()
            .flatten()
            .min()
    }

    /// Whether an offer of `id` to `to` runs now, to take a cancel back.
    pub(crate) fn delivering(&self, id: &str, to: &str) -> bool {
        self.busy.contains(&deliver_key(id, to))
    }

    pub(crate) fn plan(&mut self, now: Instant, look: Look) -> Vec<Action> {
        let mut actions = Vec::new();
        let before = std::mem::replace(&mut self.online, look.online);
        // A copy: `wake` below needs `self` mutably.
        let online = &self.online.clone();
        let came = |d: &String| online.contains(d) && !before.contains(d);
        // A contact known to be offline isn't dialled; anyone else is tried.
        let offline = |id: &String| look.contacts.contains(id) && !online.contains(id);
        let list = &look.held;
        let tick = self.tick;
        self.skipped.retain(|(key, device), at| {
            now < *at + tick
                && !came(device)
                && (list.iter())
                    .any(|h| *key == format!("copy {} {}", h.send.id, h.send.for_device))
        });
        (self.arrived).retain(|(id, to), _| {
            (list.iter()).any(|h| h.send.id == *id && h.send.for_device == *to)
        });
        let mut jobs: Vec<(String, String, Job)> = Vec::new();
        for held in look.held {
            let send = held.send;
            if send.expires_at_ms <= look.now_ms {
                continue;
            }
            let at = (send.id.clone(), send.for_device.clone());
            let since = *self.arrived.entry(at).or_insert(now);
            // Beside a direct offer: it waits while its sender is online, and
            // is offered once the sender has gone (closed Waft, out of reach):
            // seen going, or not seen for a tick, since presence may lag.
            if held.standby {
                let gone = before.contains(&send.from_device) || now >= since + tick;
                if online.contains(&send.from_device) || !gone {
                    continue;
                }
                actions.push(Action::Release(send.clone()));
            }
            let key = deliver_key(&send.id, &send.for_device);
            if !online.contains(&send.for_device) && held.wakeable && self.wake(&key, now, false) {
                actions.push(Action::Wake(send.clone()));
                self.pushed.insert(key.clone(), now);
                if !self.busy.contains(&key) {
                    self.retry.wait_until(&key, now + WAKE_FOLLOW_UPS[0]);
                }
            }
            // The device it is for, or another of the recipient's (decision 8).
            let device = (held.devices.into_iter())
                .find(|d| !offline(d))
                .unwrap_or_else(|| send.for_device.clone());
            jobs.push((key, device, Job::Deliver(send.clone())));
            // Kept only here for its own group: one more own holder gets a
            // copy (#322). A contact's desktop never copies.
            let key = format!("copy {} {}", send.id, send.for_device);
            let other = look.copy_to.iter().find(|c| {
                ![&send.from_device, &send.for_device].contains(c)
                    && !self.skipped.contains_key(&(key.clone(), (*c).clone()))
            });
            if send.group == HeldFor::MyDevices
                && send.copies.is_empty()
                && let Some(other) = other
            {
                jobs.push((key, other.clone(), Job::Copy(send)));
            }
        }
        for notice in look.notices {
            // The sender hears of a copy before an end it would close on.
            let same = |c: &CopyNotice| {
                c.to == notice.to && c.root == notice.root && c.for_device == notice.for_device
            };
            if look.copy_notices.iter().any(same) {
                continue;
            }
            let key = format!("notice {} {} {}", notice.to, notice.root, notice.for_device);
            jobs.push((key, notice.to.clone(), Job::Notice(notice)));
        }
        for notice in look.copy_notices {
            let key = format!("copied {} {}", notice.root, notice.for_device);
            jobs.push((key, notice.to.clone(), Job::CopyNotice(notice)));
        }
        self.retry.retain(|key| jobs.iter().any(|(k, ..)| k == key));
        self.wakes.retain(|key| jobs.iter().any(|(k, ..)| k == key));
        self.pushed
            .retain(|key, _| jobs.iter().any(|(k, ..)| k == key));
        for (key, device, job) in jobs {
            // Pushed awake a moment ago: dialled while it is awake, though
            // presence still has it offline (#435).
            let awake = (self.pushed.get(&key)).is_some_and(|at| now < *at + WAKE_AWAKE);
            if (offline(&device) && !awake) || self.busy.contains(&key) {
                continue;
            }
            // Its device coming online always skips the wait, not only once.
            if came(&device) {
                self.retry.forget(&key);
            }
            // A copy waits one tick after the send arrived, so it doesn't
            // race the sender's own second copy; a holder coming online later
            // doesn't start that wait again (#428).
            if let Job::Copy(send) = &job {
                let since = self.arrived[&(send.id.clone(), send.for_device.clone())];
                if now < since + tick {
                    self.retry.wait_until(&key, since + tick);
                    continue;
                }
            }
            if !self.retry.take(&key, now, false) {
                continue;
            }
            self.busy.insert(key.clone());
            actions.push(Action::Start { key, device, job });
        }
        actions
    }

    /// The job at `key` to `device` ended. `wakeable`: an offer of a held send
    /// whose device may be woken. Says whether to wake it: once early after a
    /// failed offer.
    pub(crate) fn ended(
        &mut self,
        key: &str,
        device: &str,
        end: Ended,
        wakeable: bool,
        now: Instant,
    ) -> bool {
        let woke = matches!(end, Ended::Failed) && wakeable && self.wake(key, now, true);
        if woke {
            self.pushed.insert(key.to_owned(), now);
        }
        if let Ended::Refused = end {
            self.skipped
                .insert((key.to_owned(), device.to_owned()), now);
        }
        // Pushed awake a moment ago: tried again soon, while it is awake.
        let follow_up = (self.pushed.get(key))
            .and_then(|at| WAKE_FOLLOW_UPS.iter().map(|d| *at + *d).find(|t| *t > now));
        let key = key.to_owned();
        match follow_up {
            _ if !matches!(end, Ended::Failed) => self.retry.forget(&key),
            Some(at) => self.retry.wait_until(&key, at),
            None => self.retry.failed(&key, now),
        }
        self.busy.remove(&key);
        woke
    }

    /// Whether to wake the device at `key` now: first a minute after the send
    /// was taken, then doubling, and once early after a failed offer.
    fn wake(&mut self, key: &str, now: Instant, failed_offer: bool) -> bool {
        let key = key.to_owned();
        if !self.wakes.contains(&key) {
            self.wakes.failed(&key, now);
        } else if self.wakes.take(&key, now, failed_offer) {
            self.wakes.failed(&key, now);
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::held::HeldOutcome;

    const TICK: Duration = Duration::from_secs(60);

    fn send(group: HeldFor) -> HeldSend {
        HeldSend {
            id: "root".into(),
            from_device: "sender".into(),
            for_device: "phone".into(),
            size: 1,
            expires_at_ms: u64::MAX,
            group,
            copies: Vec::new(),
        }
    }

    fn held(send: HeldSend) -> Held {
        Held {
            devices: vec![send.for_device.clone()],
            send,
            standby: false,
            wakeable: false,
        }
    }

    fn look(held: Vec<Held>, online: &[&str]) -> Look {
        Look {
            now_ms: 0,
            held,
            online: online.iter().map(|s| (*s).to_owned()).collect(),
            contacts: ["sender", "phone", "desk"].map(String::from).to_vec(),
            copy_to: online
                .iter()
                .filter(|d| **d == "desk")
                .map(|s| (*s).to_owned())
                .collect(),
            notices: Vec::new(),
            copy_notices: Vec::new(),
        }
    }

    fn started(actions: &[Action]) -> Vec<&str> {
        (actions.iter())
            .filter_map(|a| match a {
                Action::Start { key, .. } => Some(key.as_str()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn holder_copy_is_not_offered_between_expiry_and_the_next_sweep() {
        let mut s = HolderSchedule::new(TICK);
        let mut item = send(HeldFor::MyDevices);
        item.expires_at_ms = 100;
        let mut view = look(vec![held(item)], &["phone", "desk"]);
        view.now_ms = 100;
        assert!(s.plan(Instant::now(), view).is_empty());
    }

    #[test]
    fn a_standby_send_waits_while_its_sender_is_online() {
        let t0 = Instant::now();
        let mut s = HolderSchedule::new(TICK);
        let standby = || Held {
            standby: true,
            ..held(send(HeldFor::Contacts))
        };
        let online = ["sender", "phone"];
        assert!(s.plan(t0, look(vec![standby()], &online)).is_empty());
        // The sender went: released and offered.
        let actions = s.plan(t0, look(vec![standby()], &["phone"]));
        assert_eq!(actions[0], Action::Release(send(HeldFor::Contacts)));
        assert_eq!(started(&actions), ["deliver root phone"]);
        // Never seen leaving but not seen for a tick: released too.
        let mut s = HolderSchedule::new(TICK);
        assert!(s.plan(t0, look(vec![standby()], &["phone"])).is_empty());
        let actions = s.plan(t0 + TICK, look(vec![standby()], &["phone"]));
        assert_eq!(actions[0], Action::Release(send(HeldFor::Contacts)));
    }

    #[test]
    fn a_copy_waits_a_tick_after_the_send_arrived() {
        let t0 = Instant::now();
        let mut s = HolderSchedule::new(TICK);
        let mine = || vec![held(send(HeldFor::MyDevices))];
        let actions = s.plan(t0, look(mine(), &["desk"]));
        assert!(started(&actions).is_empty(), "{actions:?}");
        assert_eq!(s.next(t0), Some(t0 + TICK));
        let actions = s.plan(t0 + TICK, look(mine(), &["desk"]));
        assert_eq!(started(&actions), ["copy root phone"]);
        // Refused: not asked again within the tick.
        s.ended("copy root phone", "desk", Ended::Refused, false, t0 + TICK);
        let later = t0 + TICK + Duration::from_secs(1);
        assert!(started(&s.plan(later, look(mine(), &["desk"]))).is_empty());
    }

    #[test]
    fn a_copy_notice_goes_before_the_end_it_would_close_on() {
        let t0 = Instant::now();
        let mut s = HolderSchedule::new(TICK);
        let mut l = look(Vec::new(), &["sender"]);
        l.notices = vec![Notice {
            to: "sender".into(),
            root: "root".into(),
            for_device: "phone".into(),
            outcome: HeldOutcome::Delivered,
            receipt: None,
            stranger: false,
        }];
        l.copy_notices = vec![CopyNotice {
            to: "sender".into(),
            root: "root".into(),
            for_device: "phone".into(),
            copy: "desk".into(),
        }];
        assert_eq!(started(&s.plan(t0, l)), ["copied root phone"]);
    }

    #[test]
    fn a_woken_device_is_tried_again_while_it_is_awake() {
        let t0 = Instant::now();
        let mut s = HolderSchedule::new(TICK);
        let wakeable = || {
            vec![Held {
                wakeable: true,
                ..held(send(HeldFor::Contacts))
            }]
        };
        // First seen: the sender woke it just before, so the holder waits.
        assert!(s.plan(t0, look(wakeable(), &[])).is_empty());
        let t1 = t0 + WAKE_FIRST;
        let actions = s.plan(t1, look(wakeable(), &[]));
        assert_eq!(actions[0], Action::Wake(send(HeldFor::Contacts)));
        // Pushed awake: dialled though offline, at the first follow-up.
        assert!(started(&actions).is_empty());
        // It came online: offered at once.
        let actions = s.plan(t1, look(wakeable(), &["phone"]));
        assert_eq!(started(&actions), ["deliver root phone"]);
        assert!(s.delivering("root", "phone"));
        // It failed: woken once early, and tried at the next follow-up, not a tick later.
        let woke = s.ended("deliver root phone", "phone", Ended::Failed, true, t1);
        assert!(woke, "a failed offer wakes it once early");
        let soon = t1 + Duration::from_secs(1);
        assert!(started(&s.plan(soon, look(wakeable(), &["phone"]))).is_empty());
        let follow_up = t1 + WAKE_FOLLOW_UPS[0];
        let actions = s.plan(follow_up, look(wakeable(), &["phone"]));
        assert_eq!(started(&actions), ["deliver root phone"]);
    }

    #[test]
    fn a_failed_job_waits_a_tick_unless_its_device_comes_online() {
        let t0 = Instant::now();
        let mut s = HolderSchedule::new(TICK);
        let one = || vec![held(send(HeldFor::Contacts))];
        assert_eq!(started(&s.plan(t0, look(one(), &["phone"]))).len(), 1);
        assert!(!s.ended("deliver root phone", "phone", Ended::Failed, false, t0));
        assert!(started(&s.plan(t0, look(one(), &["phone"]))).is_empty());
        s.plan(t0, look(one(), &[]));
        assert_eq!(started(&s.plan(t0, look(one(), &["phone"]))).len(), 1);
    }
}
