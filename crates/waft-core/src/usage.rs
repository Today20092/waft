//! Usage: the anonymous daily count, derived from History. At most one report
//! per UTC day, only with consent, counting only sends finished since the last
//! report. Holds no names, files, contacts or ids.

use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use specta::Type;

use crate::CoreError;
use crate::diagnostics::Method;
use crate::history::HistoryEntry;
use crate::platform::{Storage, load_json, lock, save_json};
use crate::transfer::{Direction, Route, TransferOutcome};

const KEY: &str = "usage";
const DAY_MS: u64 = 86_400_000;
/// Byte totals are rounded to the nearest 10 MiB.
const BYTES_STEP: u64 = 10 * 1024 * 1024;
/// The API's cap on each count.
const MAX_COUNT: u32 = 100_000;
/// The API's cap on each byte total (4 TiB); it refuses a larger one.
const MAX_BYTES: u64 = 1 << 42;

/// What one daily count contains. Field names are the API's (`/ping`), so the
/// shell sends it as is, adding only the platform and version.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct UsageReport {
    /// The first count in this UTC week (Monday-based), for weekly users.
    pub new_week: bool,
    /// Sends that completed.
    pub ok: u32,
    /// Sends that failed. Cancelled and expired ones count as neither.
    pub failed: u32,
    /// Of `failed`, sends every recipient said no to.
    pub declined: u32,
    /// Of `failed`, sends that ended with a network error: couldn't connect,
    /// no answer, or the connection broke.
    pub failed_network: u32,
    /// Completed sends by how they connected.
    pub direct: u32,
    pub relay: u32,
    pub localsend: u32,
    pub wormhole: u32,
    /// Completed sends a holder delivered (ADR 0013); not in `direct`.
    pub held: u32,
    /// Sends handed to a holder because this device couldn't reach a contact
    /// that showed online (#162).
    pub held_unreachable: u32,
    /// Queued sends that waited 7 days without being delivered.
    pub stale: u32,
    /// Sends that went through the Outbox and whose recipient confirmed them
    /// here within a minute, an hour, a day and a week of being queued. Each
    /// includes the ones before it. A cancelled or declined send isn't
    /// counted; any other counts once, when it closes or turns 7 days old.
    pub delivered_1m: u32,
    pub delivered_1h: u32,
    pub delivered_24h: u32,
    pub delivered_7d: u32,
    /// The rest of those sends: not confirmed within 7 days.
    pub undelivered: u32,
    /// Of `delivered_7d` and `undelivered`, sends a holder took.
    pub via_holder: u32,
    /// Bytes of completed sends, rounded to the nearest 10 MiB.
    pub bytes_direct: u64,
    pub bytes_relay: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct State {
    /// UTC day number of the last report.
    last_day: Option<u64>,
    /// UTC Monday-based week number of the last report.
    last_week: Option<u64>,
    /// Sends that finished after this are counted; 0 until consent starts it.
    since_ms: u64,
    /// Outbox events since the last report, which History doesn't keep.
    held_unreachable: u32,
    stale: u32,
    delivered_1m: u32,
    delivered_1h: u32,
    delivered_24h: u32,
    delivered_7d: u32,
    undelivered: u32,
    via_holder: u32,
}

pub(crate) struct Usage {
    storage: Arc<dyn Storage>,
    state: Mutex<State>,
}

fn day(ms: u64) -> u64 {
    ms / DAY_MS
}

/// Weeks start on Monday; 1970-01-01 was a Thursday.
fn week(ms: u64) -> u64 {
    (day(ms) + 3) / 7
}

fn round_bytes(bytes: u64) -> u64 {
    (bytes.saturating_add(BYTES_STEP / 2) / BYTES_STEP * BYTES_STEP).min(MAX_BYTES)
}

impl Usage {
    pub(crate) fn load(storage: Arc<dyn Storage>) -> Self {
        let state = load_json(storage.as_ref(), KEY);
        Self {
            storage,
            state: Mutex::new(state),
        }
    }

    /// Consent was just given: count from now on, nothing earlier.
    pub(crate) fn start(&self, now_ms: u64) {
        let mut state = lock(&self.state);
        *state = State {
            last_day: state.last_day,
            last_week: state.last_week,
            since_ms: now_ms,
            // Drops what was counted before an earlier consent was withdrawn.
            ..State::default()
        };
        // shortcut: a failed write starts over at the next launch; the count is best effort.
        let _ = save_json(self.storage.as_ref(), KEY, &*state);
    }

    /// What the next count would contain. Before counting has started
    /// (`since_ms == 0`) it starts now, as `take` does: nothing from before Allow.
    pub(crate) fn preview(&self, entries: &[HistoryEntry], now_ms: u64) -> UsageReport {
        let state = lock(&self.state);
        let since = if state.since_ms == 0 {
            now_ms
        } else {
            state.since_ms
        };
        let mut r = report(
            entries,
            since,
            now_ms,
            state.last_week != Some(week(now_ms)),
        );
        add_events(&mut r, &state);
        r
    }

    /// A send went to a holder because its online contact couldn't be reached.
    pub(crate) fn count_held_unreachable(&self) {
        self.count(|s| s.held_unreachable = (s.held_unreachable + 1).min(MAX_COUNT));
    }

    /// `n` queued sends just went stale.
    pub(crate) fn count_stale(&self, n: u32) {
        if n > 0 {
            self.count(|s| s.stale = (s.stale + n).min(MAX_COUNT));
        }
    }

    /// A send through the Outbox is settled: confirmed `after_ms` after it was
    /// queued, or (`None`) not delivered.
    pub(crate) fn count_delivery(&self, after_ms: Option<u64>, via_holder: bool) {
        let within = |limit_ms| u32::from(after_ms.is_some_and(|ms| ms <= limit_ms));
        self.count(|s| {
            for (n, add) in [
                (&mut s.delivered_1m, within(60_000)),
                (&mut s.delivered_1h, within(3_600_000)),
                (&mut s.delivered_24h, within(DAY_MS)),
                (&mut s.delivered_7d, within(7 * DAY_MS)),
                (&mut s.undelivered, 1 - within(7 * DAY_MS)),
                (&mut s.via_holder, u32::from(via_holder)),
            ] {
                *n = (*n + add).min(MAX_COUNT);
            }
        });
    }

    fn count(&self, add: impl FnOnce(&mut State)) {
        let mut state = lock(&self.state);
        // Nothing counts before consent starts counting.
        if state.since_ms == 0 {
            return;
        }
        add(&mut state);
        // shortcut: a failed write loses this event; the count is best effort.
        let _ = save_json(self.storage.as_ref(), KEY, &*state);
    }

    /// Today's count, once per UTC day and only when `allowed`. Taking it
    /// starts the next period, so nothing is counted twice.
    pub(crate) fn take(
        &self,
        entries: &[HistoryEntry],
        allowed: bool,
        now_ms: u64,
    ) -> Option<UsageReport> {
        let mut state = lock(&self.state);
        // The clock went back: count from now rather than skip a period.
        if state.since_ms > now_ms {
            state.since_ms = now_ms;
        }
        if !allowed {
            return None;
        }
        if state.last_day == Some(day(now_ms)) {
            return None;
        }
        // Allowed before this module kept state: start counting now instead
        // of reporting the whole History.
        let first = state.since_ms == 0;
        let mut report = report(
            entries,
            state.since_ms,
            now_ms,
            state.last_week != Some(week(now_ms)),
        );
        add_events(&mut report, &state);
        let next = State {
            last_day: Some(day(now_ms)),
            last_week: Some(week(now_ms)),
            since_ms: now_ms,
            ..State::default()
        };
        // A count that can't be recorded isn't sent, so it can't repeat.
        save_json(self.storage.as_ref(), KEY, &next).ok()?;
        *state = next;
        (!first).then_some(report)
    }
}

fn add_events(r: &mut UsageReport, state: &State) {
    r.held_unreachable = state.held_unreachable;
    r.stale = state.stale;
    r.delivered_1m = state.delivered_1m;
    r.delivered_1h = state.delivered_1h;
    r.delivered_24h = state.delivered_24h;
    r.delivered_7d = state.delivered_7d;
    r.undelivered = state.undelivered;
    r.via_holder = state.via_holder;
}

/// Counts sends that finished in `(since_ms, now_ms]`.
fn report(entries: &[HistoryEntry], since_ms: u64, now_ms: u64, new_week: bool) -> UsageReport {
    let mut r = UsageReport {
        new_week,
        ..UsageReport::default()
    };
    let (mut direct_bytes, mut relay_bytes) = (0u64, 0u64);
    let sends = entries.iter().filter(|e| {
        e.direction == Direction::Send && e.finished_at_ms > since_ms && e.finished_at_ms <= now_ms
    });
    for entry in sends {
        match entry.outcome {
            TransferOutcome::Completed => {}
            // A "no" and a removed held send count as they did when they ended `Failed`.
            TransferOutcome::Failed { .. }
            | TransferOutcome::Declined
            | TransferOutcome::HeldRemoved => {
                r.failed = (r.failed + 1).min(MAX_COUNT);
                let why = match &entry.outcome {
                    TransferOutcome::Declined => Some(&mut r.declined),
                    TransferOutcome::Failed {
                        error: CoreError::Network { .. } | CoreError::Unconfirmed,
                    } => Some(&mut r.failed_network),
                    _ => None,
                };
                if let Some(why) = why {
                    *why = (*why + 1).min(MAX_COUNT);
                }
                continue;
            }
            TransferOutcome::Cancelled
            | TransferOutcome::Expired
            | TransferOutcome::HeldExpired => {
                continue;
            }
        }
        r.ok = (r.ok + 1).min(MAX_COUNT);
        let method = Method::of(entry);
        let count = match method {
            // A held send's bytes stay in `bytes_direct`: they didn't cross a relay.
            _ if entry.route == Some(Route::Held) => &mut r.held,
            Method::Direct => &mut r.direct,
            Method::Relay => &mut r.relay,
            Method::LocalSend => &mut r.localsend,
            Method::Wormhole => &mut r.wormhole,
        };
        *count = (*count + 1).min(MAX_COUNT);
        let bytes: u64 = entry.items.iter().map(|i| i.size).sum();
        let total = if method == Method::Relay {
            &mut relay_bytes
        } else {
            &mut direct_bytes
        };
        *total = total.saturating_add(bytes);
    }
    r.bytes_direct = round_bytes(direct_bytes);
    r.bytes_relay = round_bytes(relay_bytes);
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contacts::ContactId;
    use crate::platform::MemoryStorage;
    use crate::transfer::{ItemSummary, Recipient, TransferId};

    const MIB: u64 = 1024 * 1024;
    /// A Monday, 2026-11-30, at noon UTC.
    const MONDAY: u64 = 1_796_040_000_000;

    fn entry(
        direction: Direction,
        route: Route,
        outcome: TransferOutcome,
        size: u64,
        at: u64,
    ) -> HistoryEntry {
        HistoryEntry {
            id: TransferId("t".into()),
            direction,
            items: vec![ItemSummary {
                name: "x".into(),
                size,
                text: None,
            }],
            recipients: vec![Recipient::Contact {
                id: ContactId("c".into()),
            }],
            route: Some(route),
            outcome,
            started_at_ms: at,
            finished_at_ms: at,
            sources: Vec::new(),
            saved_to: None,
            peer_name: None,
            missed: Vec::new(),
            send_again_to: Vec::new(),
            next: Default::default(),
            stands_for: Vec::new(),
            unverified: false,
            held_root: None,
            already_here: false,
            needs_attention: false,
            retries: Default::default(),
            results: Default::default(),
            queued: Vec::new(),
            delivery: None,
        }
    }

    fn sent(route: Route, size: u64, at: u64) -> HistoryEntry {
        entry(Direction::Send, route, TransferOutcome::Completed, size, at)
    }

    fn usage() -> Usage {
        Usage::load(Arc::new(MemoryStorage::default()))
    }

    #[test]
    fn the_test_monday_is_a_monday() {
        assert_eq!(week(MONDAY), week(MONDAY + 6 * DAY_MS));
        assert_ne!(week(MONDAY), week(MONDAY - DAY_MS));
    }

    #[test]
    fn counts_only_sends_and_rounds_bytes() {
        let failed = TransferOutcome::Failed {
            error: CoreError::Busy,
        };
        let entries = vec![
            sent(Route::Direct, 14 * MIB, MONDAY),
            sent(Route::Local, 2 * MIB, MONDAY),
            sent(Route::Relay, 16 * MIB, MONDAY),
            entry(Direction::Send, Route::Relay, failed, 99 * MIB, MONDAY),
            entry(
                Direction::Send,
                Route::Direct,
                TransferOutcome::Cancelled,
                MIB,
                MONDAY,
            ),
            entry(
                Direction::Receive,
                Route::Direct,
                TransferOutcome::Completed,
                MIB,
                MONDAY,
            ),
            sent(Route::Direct, MIB, MONDAY - 10), // before the period
            sent(Route::Direct, MIB, MONDAY + 1),  // after now
        ];
        let r = report(&entries, MONDAY - 1, MONDAY, true);
        assert_eq!(
            r,
            UsageReport {
                new_week: true,
                ok: 3,
                failed: 1,
                direct: 2,
                relay: 1,
                localsend: 0,
                wormhole: 0,
                // 14 + 2 MiB and 16 MiB each round to 20 MiB.
                bytes_direct: 20 * MIB,
                bytes_relay: 20 * MIB,
                ..UsageReport::default()
            }
        );
        assert_eq!(round_bytes(4 * MIB), 0);
        assert_eq!(round_bytes(5 * MIB), 10 * MIB);
        assert_eq!(round_bytes(u64::MAX), MAX_BYTES);
    }

    #[test]
    fn needs_consent_and_reports_once_a_day() {
        let u = usage();
        let entries = vec![sent(Route::Direct, MIB, MONDAY + 1)];
        u.start(MONDAY);
        assert_eq!(u.take(&entries, false, MONDAY + 2), None, "no consent");
        let first = u.take(&entries, true, MONDAY + 2).expect("first count");
        assert_eq!((first.ok, first.new_week), (1, true));
        assert_eq!(u.take(&entries, true, MONDAY + 3), None, "same day");

        // Tuesday: a new day, the same week, and the old send isn't counted again.
        let tuesday = MONDAY + DAY_MS;
        let next = u.take(&entries, true, tuesday).expect("next day");
        assert_eq!((next.ok, next.new_week), (0, false));

        // Next Monday: a new week.
        let later = u
            .take(&entries, true, MONDAY + 7 * DAY_MS)
            .expect("next week");
        assert!(later.new_week);
    }

    #[test]
    fn earlier_activity_is_never_reported() {
        let u = usage();
        let entries = vec![sent(Route::Direct, MIB, MONDAY - 1)];
        // Not started yet: the preview starts now, as take does.
        assert_eq!(u.preview(&entries, MONDAY).ok, 0);
        // Allowed without a start (state lost): the first take only starts counting.
        assert_eq!(u.take(&entries, true, MONDAY), None);
        let u = usage();
        u.start(MONDAY);
        assert_eq!(u.preview(&entries, MONDAY).ok, 0);
        assert_eq!(u.take(&entries, true, MONDAY).map(|r| r.ok), Some(0));
    }

    #[test]
    fn a_clock_that_went_back_counts_from_now() {
        let u = usage();
        u.start(MONDAY + 7 * DAY_MS);
        // Not allowed, but the start still moves back to now.
        assert_eq!(u.take(&[], false, MONDAY), None);
        assert_eq!(lock(&u.state).since_ms, MONDAY);
        let entries = vec![sent(Route::Direct, MIB, MONDAY + 1)];
        let r = u.take(&entries, true, MONDAY + 2).expect("a count");
        assert_eq!(r.ok, 1);
    }

    #[test]
    fn serializes_with_the_api_field_names() {
        let json = serde_json::to_string(&UsageReport::default()).unwrap();
        assert_eq!(
            json,
            r#"{"new_week":false,"ok":0,"failed":0,"declined":0,"failed_network":0,"direct":0,"relay":0,"localsend":0,"wormhole":0,"held":0,"held_unreachable":0,"stale":0,"delivered_1m":0,"delivered_1h":0,"delivered_24h":0,"delivered_7d":0,"undelivered":0,"via_holder":0,"bytes_direct":0,"bytes_relay":0}"#
        );
    }

    #[test]
    fn says_why_sends_failed_and_counts_held_ones_apart() {
        let send = |outcome| entry(Direction::Send, Route::Direct, outcome, MIB, MONDAY);
        let network = TransferOutcome::Failed {
            error: CoreError::network("couldn't connect to the device"),
        };
        let entries = vec![
            send(TransferOutcome::Declined),
            send(network),
            send(TransferOutcome::HeldRemoved),
            sent(Route::Held, 14 * MIB, MONDAY),
        ];
        let r = report(&entries, MONDAY - 1, MONDAY, false);
        assert_eq!((r.failed, r.declined, r.failed_network), (3, 1, 1));
        assert_eq!((r.ok, r.held, r.direct), (1, 1, 0));
        assert_eq!((r.bytes_direct, r.bytes_relay), (10 * MIB, 0));
    }

    #[test]
    fn outbox_events_count_once_and_only_with_consent() {
        let u = usage();
        u.count_held_unreachable();
        u.count_stale(2);
        assert_eq!(u.preview(&[], MONDAY).stale, 0, "before consent");
        u.start(MONDAY);
        u.count_held_unreachable();
        u.count_stale(2);
        let r = u.take(&[], true, MONDAY + 1).expect("a count");
        assert_eq!((r.held_unreachable, r.stale), (1, 2));
        let next = u.take(&[], true, MONDAY + DAY_MS).expect("next day");
        assert_eq!((next.held_unreachable, next.stale), (0, 0));
    }

    #[test]
    fn a_delivery_counts_in_every_bucket_it_was_in_time_for() {
        let u = usage();
        u.count_delivery(Some(0), true); // before consent
        u.start(MONDAY);
        for after in [60_000, 60_001, DAY_MS, 7 * DAY_MS, 7 * DAY_MS + 1] {
            u.count_delivery(Some(after), false);
        }
        u.count_delivery(None, true);
        let r = u.take(&[], true, MONDAY + 1).expect("a count");
        let buckets = [
            r.delivered_1m,
            r.delivered_1h,
            r.delivered_24h,
            r.delivered_7d,
        ];
        assert_eq!(buckets, [1, 2, 3, 4]);
        assert_eq!((r.undelivered, r.via_holder), (2, 1));

        // Counted while consent was withdrawn: gone when it is given again.
        u.count_delivery(None, false);
        u.start(MONDAY + 2);
        assert_eq!(u.preview(&[], MONDAY + 3).undelivered, 0);
    }
}
