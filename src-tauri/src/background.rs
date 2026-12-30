//! What the phone's background service should be doing, and what it was told.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// What the background service is asked to do.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BackgroundWant {
    /// Stay reachable: steady presence, or a push wake's window.
    pub active: bool,
    /// A transfer runs (Android's `dataSync` type).
    pub transfer: bool,
    /// Steady presence, without a push wake's window.
    pub steady: bool,
}

#[derive(Default)]
pub struct BackgroundState {
    /// Asked for by the shell while this device should stay reachable.
    presence: AtomicBool,
    /// Asked for by the core while a transfer runs.
    transfer: AtomicBool,
    /// A push wake's window is open.
    woken: AtomicBool,
    /// What the service was last told and accepted.
    told: Mutex<BackgroundWant>,
}

impl BackgroundState {
    pub fn set_presence(&self, on: bool) {
        self.presence.store(on, Ordering::SeqCst);
    }

    pub fn set_transfer(&self, on: bool) {
        self.transfer.store(on, Ordering::SeqCst);
    }

    #[cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]
    pub fn set_woken(&self, on: bool) {
        self.woken.store(on, Ordering::SeqCst);
    }

    fn want(&self) -> BackgroundWant {
        let steady = self.presence.load(Ordering::SeqCst);
        BackgroundWant {
            active: steady || self.woken.load(Ordering::SeqCst),
            transfer: self.transfer.load(Ordering::SeqCst),
            steady,
        }
    }

    /// Tells the service, through `apply`, what is wanted now, unless it was
    /// told already. False when `apply` was refused.
    pub fn update(&self, apply: impl FnOnce(BackgroundWant) -> bool) -> bool {
        // Locked before reading, so a run that read an older want can't apply it last.
        let mut told = self.told.lock().unwrap_or_else(|e| e.into_inner());
        let want = self.want();
        if *told == want {
            return true;
        }
        // Recorded only once accepted, so a refused start is retried on the
        // next change and when the app comes back on screen. A want that
        // returns to what was recorded drops the refused one with it.
        if !apply(want) {
            return false;
        }
        *told = want;
        true
    }

    /// A transfer runs and the service doesn't carry it: Android may freeze
    /// it once Waft is off screen, so a send should pause (#886).
    #[cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]
    pub fn transfer_uncovered(&self) -> bool {
        // Locked first, so a run of [`Self::update`] under way counts.
        let told = self.told.lock().unwrap_or_else(|e| e.into_inner());
        self.transfer.load(Ordering::SeqCst) && !told.transfer
    }

    /// A successful start request was refused when the service tried
    /// to promote itself. Resume must ask again even for steady presence.
    #[cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]
    pub fn promotion_refused(&self) {
        *self.told.lock().unwrap_or_else(|e| e.into_inner()) = BackgroundWant::default();
    }

    /// The service no longer runs a transfer though one is wanted (Android
    /// dropped its `dataSync` type, #489), so the next [`Self::update`] asks
    /// for it again.
    #[cfg_attr(not(any(target_os = "android", test)), allow(dead_code))]
    pub fn transfer_dropped(&self) {
        self.told.lock().unwrap_or_else(|e| e.into_inner()).transfer = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs `update`, returning what `apply` was given (if called) and the result.
    fn update(state: &BackgroundState, accept: bool) -> (Option<BackgroundWant>, bool) {
        let mut seen = None;
        let up = state.update(|want| {
            seen = Some(want);
            accept
        });
        (seen, up)
    }

    const PRESENT: BackgroundWant = BackgroundWant {
        active: true,
        transfer: false,
        steady: true,
    };

    #[test]
    fn the_newest_want_is_applied_once() {
        let state = BackgroundState::default();
        assert_eq!(
            update(&state, true),
            (None, true),
            "nothing wanted, nothing told"
        );
        state.set_presence(true);
        state.set_transfer(true);
        state.set_transfer(false);
        assert_eq!(update(&state, true), (Some(PRESENT), true));
        assert_eq!(update(&state, true), (None, true), "told already");
        state.set_presence(false);
        state.set_woken(true);
        let woken = BackgroundWant {
            active: true,
            transfer: false,
            steady: false,
        };
        assert_eq!(update(&state, true), (Some(woken), true));
    }

    #[test]
    fn a_refused_start_is_retried() {
        let state = BackgroundState::default();
        state.set_presence(true);
        assert_eq!(update(&state, false), (Some(PRESENT), false));
        // Back on screen: asked again.
        assert_eq!(update(&state, true), (Some(PRESENT), true));
    }

    #[test]
    fn a_want_back_to_what_was_told_drops_a_refused_one() {
        let state = BackgroundState::default();
        state.set_presence(true);
        assert_eq!(update(&state, false), (Some(PRESENT), false));
        state.set_presence(false);
        assert_eq!(update(&state, true), (None, true));
    }

    #[test]
    fn a_transfer_is_uncovered_only_without_the_service() {
        let state = BackgroundState::default();
        assert!(!state.transfer_uncovered(), "nothing runs");
        state.set_transfer(true);
        update(&state, false);
        assert!(state.transfer_uncovered(), "Android refused the service");
        update(&state, true);
        assert!(!state.transfer_uncovered());
        state.transfer_dropped();
        assert!(state.transfer_uncovered(), "its daily budget ran out");
        update(&state, true);
        state.promotion_refused();
        assert!(state.transfer_uncovered(), "it never got to run");
        state.set_transfer(false);
        assert!(!state.transfer_uncovered());
    }

    #[test]
    fn a_dropped_transfer_is_asked_for_again() {
        let state = BackgroundState::default();
        state.set_presence(true);
        state.set_transfer(true);
        let transfer = BackgroundWant {
            transfer: true,
            ..PRESENT
        };
        assert_eq!(update(&state, true), (Some(transfer), true));
        state.transfer_dropped();
        assert_eq!(update(&state, true), (Some(transfer), true));
        assert_eq!(update(&state, true), (None, true));
    }
}

#[test]
fn promotion_refused_after_start_can_be_retried_on_resume() {
    let state = BackgroundState::default();
    state.set_presence(true);
    assert!(state.update(|_| true));
    state.promotion_refused();
    let mut retried = false;
    state.update(|_| {
        retried = true;
        true
    });
    assert!(retried);
}
