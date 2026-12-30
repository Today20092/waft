//! Volunteer mode (issue #298): what a holder gives strangers, and what they
//! used of it. Every limit is checked and charged before a byte is taken, so
//! many senders at once can't pass one together, and the charge is saved, so
//! a restart doesn't hand it out again.
//!
//! Identities cost nothing, so the limits for one sender only slow a sender
//! who makes new ones. The total space and the data cap are what protect; the
//! cap holds deliveries back only with `cap_pauses_deliveries`.
#![cfg_attr(target_family = "wasm", allow(dead_code))]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use n0_future::time::Instant;
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;

use super::DAY_MS;
use crate::error::{CoreError, Result};
use crate::platform::{Storage, load_json, lock, save_json};

const KEY: &str = "held_volunteer";
const GB: u64 = 1 << 30;
const MB: u64 = 1 << 20;
/// How many strangers are dialled at once: most of them are off.
const DIALS: usize = 16;
/// A transfer slower than this is cut off, so nobody keeps a place for days.
const SLOWEST: u64 = 128 << 10;
const GRACE: Duration = Duration::from_secs(5 * 60);
/// How long a delivery waits for one of the places for transfers.
const PLACE_WAIT: Duration = Duration::from_secs(10);

/// What a volunteer gives strangers. The host sets it with
/// [`crate::Core::set_volunteer`], at each start and whenever it changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Volunteer {
    pub on: bool,
    /// Take nothing new, but keep delivering.
    pub paused: bool,
    /// Where strangers' sends are kept; `None`: with the others.
    pub dir: Option<PathBuf>,
    pub limit_bytes: u64,
    pub max_send_bytes: u64,
    /// Held for one sender at once.
    pub sender_bytes: u64,
    /// Held at once.
    pub max_sends: u32,
    pub keep_hours: u32,
    /// In and out together, for each day and month in UTC.
    pub day_bytes: u64,
    pub month_bytes: u64,
    /// At the data cap, also hold back deliveries.
    pub cap_pauses_deliveries: bool,
    /// Bytes a second, for all strangers together.
    pub upload_rate: u64,
    pub download_rate: u64,
    pub senders_per_day: u32,
    pub sender_sends_per_day: u32,
    pub sender_bytes_per_day: u64,
    /// Transfers at the same time, in and out together.
    pub transfers: u32,
    /// The UTC hours it takes sends in, from the first up to the second,
    /// past midnight when the second is lower. `None`: always.
    pub hours: Option<(u8, u8)>,
    /// Device ids outside the hours and the limits for people.
    pub allowed: Vec<String>,
    /// Device ids it never holds from or for.
    pub refused: Vec<String>,
}

impl Default for Volunteer {
    fn default() -> Self {
        Self {
            on: false,
            paused: false,
            dir: None,
            limit_bytes: 5 * GB,
            max_send_bytes: GB,
            sender_bytes: GB,
            max_sends: 100,
            keep_hours: 72,
            day_bytes: 10 * GB,
            month_bytes: 100 * GB,
            cap_pauses_deliveries: false,
            upload_rate: 5 * MB,
            download_rate: 5 * MB,
            senders_per_day: 50,
            sender_sends_per_day: 10,
            sender_bytes_per_day: 2 * GB,
            transfers: 4,
            hours: None,
            allowed: Vec::new(),
            refused: Vec::new(),
        }
    }
}

impl Volunteer {
    fn open_at(&self, now_ms: u64) -> bool {
        let hour = (now_ms / (60 * 60 * 1000) % 24) as u8;
        self.hours.is_none_or(|(from, to)| {
            if from < to {
                (from..to).contains(&hour)
            } else {
                hour >= from || hour < to
            }
        })
    }

    fn time_for(&self, size: u64) -> Duration {
        let share = self.upload_rate.min(self.download_rate) / u64::from(self.transfers.max(1));
        GRACE + Duration::from_secs(size / share.clamp(1, SLOWEST))
    }
}

/// Whether a volunteer takes strangers' sends now, and if not, why.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum VolunteerState {
    Off,
    Paused,
    OutsideHours,
    /// The chosen folder isn't there (an unplugged drive).
    FolderMissing,
    DataCapReached,
    Full,
    Taking,
}

/// What strangers use of each limit: numbers only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Volunteering {
    pub state: VolunteerState,
    pub held_sends: usize,
    pub max_sends: u32,
    pub used_bytes: u64,
    pub limit_bytes: u64,
    pub day_bytes: u64,
    pub day_limit_bytes: u64,
    pub month_bytes: u64,
    pub month_limit_bytes: u64,
    pub senders_today: usize,
    pub senders_per_day: u32,
    pub transfers: u32,
    pub max_transfers: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Sender {
    sends: u32,
    bytes: u64,
}

/// What was used, saved at each change.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Usage {
    day: u64,
    month: u64,
    day_bytes: u64,
    month_bytes: u64,
    senders: BTreeMap<String, Sender>,
    /// The chosen folder, once made: gone later, it is an unplugged drive.
    dir: Option<PathBuf>,
}

/// The day since 1970 and the month since year 0, in UTC.
fn date(now_ms: u64) -> (u64, u64) {
    let day = now_ms / DAY_MS;
    // Howard Hinnant's `civil_from_days` (public domain): years start in March.
    let z = day + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let month = (5 * doy + 2) / 153;
    (day, (era * 400 + yoe) * 12 + month + 2)
}

impl Usage {
    fn roll(&mut self, now_ms: u64) {
        let (day, month) = date(now_ms);
        if self.day != day {
            self.day = day;
            self.day_bytes = 0;
            self.senders.clear();
        }
        if self.month != month {
            self.month = month;
            self.month_bytes = 0;
        }
    }

    fn room(&self, limits: &Volunteer, size: u64) -> bool {
        let fits = |used: u64, cap| used.saturating_add(size) <= cap;
        fits(self.day_bytes, limits.day_bytes) && fits(self.month_bytes, limits.month_bytes)
    }
}

struct State {
    limits: Volunteer,
    usage: Usage,
    active: u32,
}

impl State {
    fn delivers(&mut self, size: u64, now_ms: u64) -> bool {
        self.usage.roll(now_ms);
        !self.limits.cap_pauses_deliveries || self.usage.room(&self.limits, size)
    }
}

pub(crate) struct Volunteers {
    storage: Arc<dyn Storage>,
    state: Mutex<State>,
    up: Pace,
    down: Pace,
    pub(crate) dials: Arc<Semaphore>,
}

impl Volunteers {
    pub(super) fn load(storage: Arc<dyn Storage>) -> Arc<Self> {
        let usage = load_json(storage.as_ref(), KEY);
        Arc::new(Self {
            storage,
            state: Mutex::new(State {
                limits: Volunteer::default(),
                usage,
                active: 0,
            }),
            up: Pace::default(),
            down: Pace::default(),
            dials: Arc::new(Semaphore::new(DIALS)),
        })
    }

    /// The longest a transfer of `size` may take.
    pub(crate) fn time_for(&self, size: u64) -> Duration {
        lock(&self.state).limits.time_for(size)
    }

    pub(crate) fn limits(&self) -> Volunteer {
        lock(&self.state).limits.clone()
    }

    /// The limits from now on. Makes a newly chosen folder.
    pub(crate) fn set(&self, limits: Volunteer) -> Result<()> {
        let mut state = lock(&self.state);
        if limits.on && state.usage.dir != limits.dir {
            if let Some(dir) = &limits.dir {
                std::fs::create_dir_all(dir).map_err(CoreError::storage)?;
            }
            let mut usage = state.usage.clone();
            usage.dir = limits.dir.clone();
            save_json(self.storage.as_ref(), KEY, &usage)?;
            state.usage = usage;
        }
        state.limits = limits;
        Ok(())
    }

    /// Whether it holds from `from` for `target` at all now, room or not.
    pub(crate) fn consents(&self, from: &str, target: &str, now_ms: u64) -> bool {
        let state = lock(&self.state);
        let v = &state.limits;
        let refused = |id: &str| v.refused.iter().any(|r| r == id);
        let allowed = v.allowed.iter().any(|a| a == from);
        v.on && !v.paused && !refused(from) && !refused(target) && (allowed || v.open_at(now_ms))
    }

    /// Whether a held send of `size` may be delivered now.
    pub(crate) fn delivers(&self, size: u64, now_ms: u64) -> bool {
        lock(&self.state).delivers(size, now_ms)
    }

    /// Takes a place for a send of `size` from `from`, and charges it in full.
    /// What didn't arrive is given back when the [`Passage`] is dropped.
    pub(crate) fn take_in(
        self: &Arc<Self>,
        from: &str,
        size: u64,
        now_ms: u64,
    ) -> std::result::Result<Passage, &'static str> {
        let mut state = lock(&self.state);
        state.usage.roll(now_ms);
        let State {
            limits,
            usage,
            active,
        } = &*state;
        if size > limits.max_send_bytes {
            return Err("the send is too large");
        }
        if *active >= limits.transfers {
            return Err("too many transfers at once");
        }
        if !usage.room(limits, size) {
            return Err("the data cap is reached");
        }
        let limited = !limits.allowed.iter().any(|a| a == from);
        if limited {
            let known = usage.senders.get(from);
            let others = usage.senders.len() as u64;
            if known.is_none() && others >= u64::from(limits.senders_per_day) {
                return Err("too many senders today");
            }
            let used = known.cloned().unwrap_or_default();
            if used.sends >= limits.sender_sends_per_day
                || used.bytes.saturating_add(size) > limits.sender_bytes_per_day
            {
                return Err("this sender used its share for today");
            }
        }
        let sender = limited.then(|| from.to_owned());
        self.charge(&mut state, sender, size, true)
            .ok_or("the usage can't be saved")
    }

    /// Takes a place to deliver `size`; `Ok(None)` when all are taken.
    fn take_out(self: &Arc<Self>, size: u64, now_ms: u64) -> std::io::Result<Option<Passage>> {
        // One lock for the look and the charge, or two could take the last room.
        let mut state = lock(&self.state);
        if !state.delivers(size, now_ms) {
            return Err(std::io::Error::other("the data cap is reached"));
        }
        if state.active >= state.limits.transfers {
            return Ok(None);
        }
        self.charge(&mut state, None, size, false)
            .map(Some)
            .ok_or_else(|| std::io::Error::other("the usage can't be saved"))
    }

    fn charge(
        self: &Arc<Self>,
        state: &mut State,
        sender: Option<String>,
        size: u64,
        incoming: bool,
    ) -> Option<Passage> {
        let mut usage = state.usage.clone();
        usage.day_bytes = usage.day_bytes.saturating_add(size);
        usage.month_bytes = usage.month_bytes.saturating_add(size);
        if let Some(from) = &sender {
            let s = usage.senders.entry(from.clone()).or_default();
            s.sends += 1;
            s.bytes = s.bytes.saturating_add(size);
        }
        save_json(self.storage.as_ref(), KEY, &usage).ok()?;
        state.usage = usage;
        state.active += 1;
        Some(Passage {
            volunteers: self.clone(),
            sender,
            day: state.usage.day,
            month: state.usage.month,
            size,
            moved: AtomicU64::new(0),
            kept: AtomicBool::new(false),
            incoming,
        })
    }

    /// `held`: what each stranger's send held now costs of the space.
    pub(super) fn now(&self, held: &[u64], now_ms: u64) -> Volunteering {
        let mut state = lock(&self.state);
        state.usage.roll(now_ms);
        let (v, usage) = (&state.limits, &state.usage);
        let used_bytes = held.iter().sum();
        let state_now = if !v.on {
            VolunteerState::Off
        } else if v.paused {
            VolunteerState::Paused
        } else if missing(v.dir.as_deref()) {
            VolunteerState::FolderMissing
        } else if usage.day_bytes >= v.day_bytes || usage.month_bytes >= v.month_bytes {
            VolunteerState::DataCapReached
        } else if used_bytes >= v.limit_bytes || held.len() as u64 >= u64::from(v.max_sends) {
            VolunteerState::Full
        } else if !v.open_at(now_ms) {
            VolunteerState::OutsideHours
        } else {
            VolunteerState::Taking
        };
        Volunteering {
            state: state_now,
            held_sends: held.len(),
            max_sends: v.max_sends,
            used_bytes,
            limit_bytes: v.limit_bytes,
            day_bytes: usage.day_bytes,
            day_limit_bytes: v.day_bytes,
            month_bytes: usage.month_bytes,
            month_limit_bytes: v.month_bytes,
            senders_today: usage.senders.len(),
            senders_per_day: v.senders_per_day,
            transfers: state.active,
            max_transfers: v.transfers,
        }
    }
}

/// A chosen folder that isn't there.
pub(super) fn missing(dir: Option<&Path>) -> bool {
    dir.is_some_and(|d| !d.is_dir())
}

/// One stranger's transfer while it runs: its place, its charge and its pace.
pub(crate) struct Passage {
    volunteers: Arc<Volunteers>,
    /// Whose share it counts against; `None` for a delivery or an allowed id.
    sender: Option<String>,
    day: u64,
    month: u64,
    size: u64,
    moved: AtomicU64,
    kept: AtomicBool,
    incoming: bool,
}

impl Passage {
    /// Counts `bytes` and waits for their turn. False past the size it was
    /// charged for.
    pub(crate) async fn pass(&self, bytes: usize) -> bool {
        let bytes = bytes as u64;
        let moved = self.moved.fetch_add(bytes, Ordering::SeqCst) + bytes;
        if self.incoming && moved > self.size {
            return false;
        }
        let limits = self.volunteers.limits();
        let (pace, rate) = match self.incoming {
            true => (&self.volunteers.down, limits.download_rate),
            false => (&self.volunteers.up, limits.upload_rate),
        };
        pace.wait(bytes, rate).await;
        true
    }

    /// The send arrived whole.
    pub(crate) fn kept(&self) {
        self.kept.store(true, Ordering::SeqCst);
    }

    pub(crate) fn time(&self) -> Duration {
        self.volunteers.time_for(self.size)
    }
}

impl Drop for Passage {
    fn drop(&mut self) {
        let moved = self.moved.load(Ordering::SeqCst);
        let settle = |used: u64| used.saturating_sub(self.size).saturating_add(moved);
        let mut state = lock(&self.volunteers.state);
        state.active = state.active.saturating_sub(1);
        let usage = &mut state.usage;
        if usage.month == self.month {
            usage.month_bytes = settle(usage.month_bytes);
        }
        if usage.day == self.day {
            usage.day_bytes = settle(usage.day_bytes);
            if let Some(from) = &self.sender
                && let Some(s) = usage.senders.get_mut(from)
            {
                s.bytes = settle(s.bytes);
                // A cut-off try isn't one of its sends, but its bytes count.
                if !self.kept.load(Ordering::SeqCst) {
                    s.sends = s.sends.saturating_sub(1);
                }
                if *s == Sender::default() {
                    usage.senders.remove(from);
                }
            }
        }
        // Not saved: the full charge stays until the day or month is over.
        if let Err(e) = save_json(self.volunteers.storage.as_ref(), KEY, &state.usage) {
            log::warn!("the volunteer usage wasn't saved: {e}");
        }
    }
}

/// The delivery of one stranger's send: takes its place once the recipient
/// said yes and the first file is asked for, not while a person decides.
pub(crate) struct Delivery {
    volunteers: Arc<Volunteers>,
    size: u64,
    passage: tokio::sync::OnceCell<Arc<Passage>>,
}

impl Delivery {
    pub(crate) fn new(volunteers: Arc<Volunteers>, size: u64) -> Arc<Self> {
        Arc::new(Self {
            volunteers,
            size,
            passage: Default::default(),
        })
    }

    async fn start(&self) -> std::io::Result<Arc<Passage>> {
        let until = Instant::now() + PLACE_WAIT;
        let start = || async {
            loop {
                let now = crate::history::now_ms();
                if let Some(passage) = self.volunteers.take_out(self.size, now)? {
                    return Ok(Arc::new(passage));
                }
                if Instant::now() >= until {
                    return Err(std::io::Error::other("too many transfers at once"));
                }
                n0_future::time::sleep(Duration::from_millis(250)).await;
            }
        };
        self.passage.get_or_try_init(start).await.cloned()
    }

    /// The file at `path`, read no faster than the upload limit.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) async fn open(&self, path: PathBuf) -> std::io::Result<tokio::io::DuplexStream> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        const PIECE: usize = 64 << 10;
        let passage = self.start().await?;
        let mut file = tokio::fs::File::open(path).await?;
        let (pipe, mut writer) = tokio::io::duplex(4 * PIECE);
        // Ends when the file does or nobody reads: a short file then fails.
        n0_future::task::spawn(async move {
            let mut piece = vec![0; PIECE];
            while let Ok(n @ 1..) = file.read(&mut piece).await {
                passage.pass(n).await;
                if writer.write_all(&piece[..n]).await.is_err() {
                    break;
                }
            }
        });
        Ok(pipe)
    }
}

/// Spreads bytes over time: each piece waits until those before it are paid.
#[derive(Default)]
struct Pace(Mutex<Option<Instant>>);

impl Pace {
    async fn wait(&self, bytes: u64, rate: u64) {
        let start = {
            let mut next = lock(&self.0);
            let now = Instant::now();
            let start = next.map_or(now, |at| at.max(now));
            *next = Some(start + Duration::from_secs_f64(bytes as f64 / rate.max(1) as f64));
            start
        };
        n0_future::time::sleep_until(start).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::MemoryStorage;

    const HOUR: u64 = DAY_MS / 24;
    /// 2026-12-30 12:00 UTC.
    const NOON: u64 = 1_798_632_000_000;

    fn with(change: impl FnOnce(&mut Volunteer)) -> (Arc<Volunteers>, Arc<MemoryStorage>) {
        let storage = Arc::new(MemoryStorage::default());
        let v = Volunteers::load(storage.clone());
        let mut limits = Volunteer {
            on: true,
            ..Volunteer::default()
        };
        change(&mut limits);
        v.set(limits).unwrap();
        (v, storage)
    }

    /// A send of `size` that arrives whole.
    fn arrives(v: &Arc<Volunteers>, from: &str, size: u64, now: u64) -> bool {
        let Ok(p) = v.take_in(from, size, now) else {
            return false;
        };
        p.moved.store(size, Ordering::SeqCst);
        p.kept();
        true
    }

    #[test]
    fn off_paused_lists_and_hours() {
        assert!(!Volunteer::default().on, "off unless chosen");
        let (v, _) = with(|l| {
            l.hours = Some((22, 6));
            l.allowed = vec!["friend".into()];
            l.refused = vec!["mallory".into()];
        });
        let at = |hour: u64| NOON - 12 * HOUR + hour * HOUR;
        let open: Vec<u64> = (0..24)
            .filter(|h| v.consents("sam", "to", at(*h)))
            .collect();
        assert_eq!(open, [0, 1, 2, 3, 4, 5, 22, 23]);
        assert!(v.consents("friend", "to", at(12)));
        assert!(!v.consents("mallory", "to", at(23)));
        assert!(!v.consents("sam", "mallory", at(23)));
        for (on, paused) in [(false, false), (true, true)] {
            let mut limits = v.limits();
            (limits.on, limits.paused) = (on, paused);
            v.set(limits).unwrap();
            assert!(!v.consents("friend", "to", at(23)));
        }
    }

    #[test]
    fn a_month_is_a_calendar_month() {
        let month = |ms| date(ms).1;
        assert_eq!(month(NOON), month(NOON + DAY_MS));
        assert_eq!(month(NOON) + 1, month(NOON + 2 * DAY_MS), "New Year");
        // 2028-02-29 and 2028-03-01.
        assert_eq!(month(1_835_438_400_000) + 1, month(1_835_481_600_000));
    }

    #[test]
    fn the_data_cap_counts_both_ways_until_the_day_and_month_are_over() {
        let (v, _) = with(|l| {
            l.day_bytes = 100;
            l.month_bytes = 150;
        });
        assert!(arrives(&v, "a", 60, NOON));
        assert!(!arrives(&v, "b", 41, NOON), "it would pass the cap");
        let out = v.take_out(40, NOON).unwrap().unwrap();
        out.moved.store(40, Ordering::SeqCst);
        drop(out);
        assert_eq!(v.now(&[], NOON).state, VolunteerState::DataCapReached);
        assert!(!arrives(&v, "b", 1, NOON));
        assert!(v.delivers(40, NOON), "only new sends stop");
        let mut limits = v.limits();
        limits.cap_pauses_deliveries = true;
        v.set(limits).unwrap();
        assert!(!v.delivers(40, NOON));
        assert!(v.take_out(40, NOON).is_err());
        // The next day has room again, up to what is left of the month.
        assert!(v.delivers(40, NOON + DAY_MS));
        assert!(!arrives(&v, "b", 51, NOON + DAY_MS));
        assert!(arrives(&v, "b", 50, NOON + DAY_MS));
        assert!(arrives(&v, "b", 60, NOON + 2 * DAY_MS), "a new month");
    }

    #[test]
    fn people_limits_and_the_allowed_list() {
        let (v, _) = with(|l| {
            l.senders_per_day = 2;
            l.sender_sends_per_day = 2;
            l.sender_bytes_per_day = 100;
            l.max_send_bytes = 80;
            l.allowed = vec!["friend".into()];
        });
        assert!(!arrives(&v, "a", 81, NOON), "larger than one send may be");
        assert!(arrives(&v, "a", 60, NOON));
        assert!(!arrives(&v, "a", 41, NOON), "its bytes for today");
        assert!(arrives(&v, "a", 1, NOON));
        assert!(!arrives(&v, "a", 1, NOON), "its sends for today");
        assert!(arrives(&v, "b", 1, NOON));
        assert!(!arrives(&v, "c", 1, NOON), "a third sender");
        for _ in 0..3 {
            assert!(arrives(&v, "friend", 80, NOON));
        }
        assert!(!arrives(&v, "friend", 81, NOON), "still one send's size");
        assert!(arrives(&v, "c", 1, NOON + DAY_MS));
    }

    /// Many senders at once: each place and byte is charged before any arrive.
    #[test]
    fn senders_at_once_cant_pass_a_limit_together() {
        let (v, _) = with(|l| {
            l.transfers = 8;
            l.day_bytes = 50;
        });
        let taken: Vec<_> = std::thread::scope(|s| {
            let tries: Vec<_> = (0..32)
                .map(|i| {
                    let v = v.clone();
                    s.spawn(move || v.take_in(&format!("new{i}"), 10, NOON).ok())
                })
                .collect();
            tries
                .into_iter()
                .filter_map(|t| t.join().unwrap())
                .collect()
        });
        assert_eq!(taken.len(), 5);
        drop(taken);
        let after = v.now(&[], NOON);
        assert_eq!((after.day_bytes, after.transfers), (0, 0), "nothing came");
        assert_eq!(after.senders_today, 0);

        let (v, _) = with(|l| {
            l.transfers = 64;
            l.day_bytes = 50;
            l.cap_pauses_deliveries = true;
        });
        let out: Vec<_> = std::thread::scope(|s| {
            let tries: Vec<_> = (0..32)
                .map(|_| s.spawn(|| v.take_out(10, NOON).ok().flatten()))
                .collect();
            tries
                .into_iter()
                .filter_map(|t| t.join().unwrap())
                .collect()
        });
        assert_eq!(out.len(), 5, "deliveries too");

        let (v, _) = with(|l| l.transfers = 1);
        let first = v.take_in("a", 1, NOON).unwrap();
        assert!(v.take_in("b", 1, NOON).is_err());
        assert!(v.take_out(1, NOON).unwrap().is_none());
        drop(first);
        assert!(v.take_in("b", 1, NOON).is_ok());
    }

    #[test]
    fn a_cut_off_send_pays_for_what_came_and_a_restart_forgets_nothing() {
        let (v, storage) = with(|_| {});
        let cut = v.take_in("a", 100, NOON).unwrap();
        cut.moved.store(30, Ordering::SeqCst);
        drop(cut);
        assert!(arrives(&v, "b", 10, NOON));
        assert_eq!(v.now(&[], NOON).day_bytes, 40);
        let sends = |v: &Volunteers, from: &str| lock(&v.state).usage.senders[from].sends;
        assert_eq!((sends(&v, "a"), sends(&v, "b")), (0, 1));

        // Killed in the middle: the whole charge stays.
        std::mem::forget(v.take_in("c", 100, NOON).unwrap());
        let v = Volunteers::load(storage);
        let after = v.now(&[], NOON);
        assert_eq!((after.day_bytes, after.month_bytes), (140, 140));
        assert_eq!((after.senders_today, after.transfers), (3, 0));
        assert_eq!(after.state, VolunteerState::Off, "until it is set again");
    }

    #[tokio::test(start_paused = true)]
    async fn all_strangers_share_one_speed() {
        let (v, _) = with(|l| l.download_rate = 1000);
        let a = v.take_in("a", 2000, NOON).unwrap();
        let b = v.take_in("b", 2000, NOON).unwrap();
        let start = Instant::now();
        for _ in 0..4 {
            assert!(a.pass(500).await && b.pass(500).await);
        }
        assert!(start.elapsed() >= Duration::from_millis(3500));
        assert!(!a.pass(1).await, "more than it said");
        // The other way has a speed of its own.
        let out = v.take_out(500, NOON).unwrap().unwrap();
        let start = Instant::now();
        out.pass(500).await;
        assert!(start.elapsed() < Duration::from_millis(100));
    }

    #[test]
    fn a_chosen_folder_is_made_once() {
        let dir = tempfile::tempdir().unwrap();
        let drive = dir.path().join("drive");
        let (v, _) = with(|l| l.dir = Some(drive.clone()));
        assert!(drive.is_dir());
        std::fs::remove_dir(&drive).unwrap();
        v.set(v.limits()).unwrap();
        assert!(!drive.exists());
        assert_eq!(v.now(&[], NOON).state, VolunteerState::FolderMissing);
    }
}
