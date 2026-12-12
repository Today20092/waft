//! OS notifications for core [`Notification`]s, and their buttons' answers.

use std::sync::{Arc, OnceLock, mpsc};

use tauri::AppHandle;
use tauri_plugin_notification::{Action, ActionType, NotificationExt};
use waft_core::{
    Core, Notification, PairRequestId, QuestionAnswer, QuestionId, SendAction, TransferId,
};

use crate::notification_text;

/// Shows notifications in order on their own thread: Kotlin and Swift calls
/// can be slow, and the core notifies from its async tasks.
pub struct Notifier(mpsc::Sender<Notification>);

impl Notifier {
    pub fn start(app: AppHandle) -> Self {
        let (jobs, queue) = mpsc::channel();
        std::thread::spawn(move || run_jobs(app, queue));
        Self(jobs)
    }

    pub fn show(&self, note: Notification) {
        let _ = self.0.send(note);
    }
}

/// What a tap on a notification or one of its buttons asks for.
#[derive(Debug, PartialEq)]
enum Tap {
    /// The question it was shown for, which the core checks is still open.
    Answer(TransferId, QuestionId, QuestionAnswer),
    /// Does what a send's notification offered: retry, check or send again.
    Resend(TransferId),
    /// Opens what a receive saved, or its folder.
    Show(TransferId),
    /// Opens the transfer's History row.
    Details(TransferId),
}

/// Lets a notification's buttons do their work, and a tap open the window,
/// where an open question's sheet waits, or at the finished transfer's History
/// row. Each is checked against the core's state when it arrives: it may be
/// late, from before a restart, or come twice. Set up before the core starts,
/// which fills `core`: desktop shows buttons only once something listens for them.
pub fn answer_from_notifications(app: &AppHandle, core: Arc<OnceLock<Arc<Core>>>) {
    let handle = app.clone();
    let result = app.notification().on_action(move |done| {
        // iOS reports a swipe too.
        if done.action_id() == "dismiss" {
            return;
        }
        // Android opens the app itself, and says nothing of which was tapped.
        let shown = done.notification().map(|n| n.id());
        let finished = |core: &Core| {
            let mut rows = core.history().into_iter().map(|row| row.id);
            rows.find(|id| shown == Some(notification_id(&id.0)))
        };
        let tap = tap_of(done.action_id())
            .or_else(|| core.get().and_then(|c| finished(c)).map(Tap::Details));
        match (tap, core.get()) {
            (Some(Tap::Answer(id, question, answer)), Some(core)) => {
                // Answered in the app first, or the sender gave up: the window says what is left.
                if let Err(err) = core.answer_question(&id, &question, answer) {
                    log::info!("an old notification changed nothing: {err}");
                    crate::show_main(&handle);
                }
            }
            (Some(Tap::Resend(id)), Some(core)) => {
                let (core, handle) = (core.clone(), handle.clone());
                tauri::async_runtime::spawn(async move {
                    if let Err(err) = core.act_on_send(&id).await {
                        // Files gone, or no answer: the app's History row says so and offers a fix.
                        log::info!("acting on a send from its notification: {err}");
                        show_details(&handle, &id);
                    }
                });
            }
            (Some(Tap::Show(id)), Some(core)) => {
                let row = core.history().into_iter().find(|row| row.id == id);
                let handle = handle.clone();
                tauri::async_runtime::spawn(async move {
                    let shown = match row.and_then(|row| row.saved_to) {
                        Some(path) => crate::reveal_in_folder(handle.clone(), path).await,
                        None => Err(waft_core::CoreError::NotFound {
                            what: "saved file".into(),
                        }),
                    };
                    if let Err(err) = shown {
                        log::info!("show from a notification: {err}");
                        show_details(&handle, &id);
                    }
                });
            }
            (Some(Tap::Details(id) | Tap::Resend(id) | Tap::Show(id)), _) => {
                show_details(&handle, &id);
            }
            // A plain tap, or a button from before the core started: the window has the answer.
            (None | Some(Tap::Answer(..)), _) => crate::show_main(&handle),
        }
    });
    if let Err(err) = result {
        log::warn!("notification actions unavailable: {err}");
    }
}

/// Brings the app up at `id`'s History row.
fn show_details(app: &AppHandle, id: &TransferId) {
    crate::external::offer_link(Some(app), format!("waft://history#{}", id.0));
    crate::show_main(app);
}

/// The buttons of `note`'s notification and the transfer it is filed under.
/// Each names what it answers in its own action id: Android's plugin reports a
/// tapped button without its notification. [`tap_of`] reads them back.
fn buttons(note: &Notification) -> Option<(&TransferId, Vec<Action>)> {
    let answer = |action: &str, id: &TransferId, question: &QuestionId, title| {
        Action::builder(format!("{action}:{}:{}", question.0, id.0), title)
    };
    let button =
        |action: &str, id: &TransferId, title| Action::builder(format!("{action}:{}", id.0), title);
    let details = |id| button("details", id, notification_text::history_row()).build();
    let act = |id, action| button("resend", id, notification_text::send_action(action)).build();
    Some(match note {
        // A tap opens the app instead: accepting lets the folder's later sends
        // in unasked, which the offer's sheet explains.
        Notification::IncomingOffer {
            drop_folder: Some(_),
            ..
        } => return None,
        Notification::IncomingOffer {
            id,
            question,
            instead_of,
            ..
        } => {
            let (accept, decline) = notification_text::offer_actions(instead_of.is_some());
            let accept = answer("accept", id, question, accept);
            let decline = answer("decline", id, question, decline).destructive(true);
            (id, vec![accept.build(), decline.build()])
        }
        Notification::OfferDeclined { id, question } => {
            let undo = answer("undo", id, question, notification_text::undo());
            (id, vec![undo.build()])
        }
        Notification::ReceiveConflict { id, question, .. } => {
            let (keep_both, replace) = notification_text::conflict_actions();
            let keep_both = answer("keepBoth", id, question, keep_both);
            // Writes over files, so not from a locked screen (iOS; on Android
            // every button opens the app, which asks to unlock first). Not
            // also destructive: the plugin's iOS options would drop the unlock.
            let replace = answer("replace", id, question, replace).requires_authentication(true);
            (id, vec![keep_both.build(), replace.build()])
        }
        Notification::Received {
            id, alert, saved, ..
        } => {
            let mut actions = vec![details(id)];
            if *saved {
                let show = button("show", id, notification_text::show_saved());
                actions.insert(0, show.build());
            }
            (alert, actions)
        }
        Notification::TransferFailed { id, resend, .. } => {
            let mut actions = vec![details(id)];
            if *resend {
                actions.insert(0, act(id, SendAction::SendAgain));
            }
            (id, actions)
        }
        Notification::SendEnded { id, action, .. } => {
            let mut actions = vec![details(id)];
            if let Some(action) = action {
                actions.insert(0, act(id, *action));
            }
            (id, actions)
        }
        _ => return None,
    })
}

/// Action types registered at once, one per slot.
const ACTION_SLOTS: usize = 16;

/// The action types of the notifications shown, one slot each. iOS keeps
/// only the set registered last, so every slot is registered each time; and a
/// slot's id is reused only once its notification went, so a button always
/// answers the transfer its own notification showed.
#[derive(Default)]
struct ActionSlots {
    types: Vec<Option<(TransferId, ActionType)>>,
    next: usize,
}

impl ActionSlots {
    /// Registers `id`'s `actions` and returns their action type's id.
    fn register(
        &mut self,
        app: &AppHandle,
        id: &TransferId,
        actions: Vec<Action>,
    ) -> tauri_plugin_notification::Result<String> {
        let slot = self.slot(id);
        let kind = format!("waft{slot}");
        let actions = ActionType::builder(&kind).actions(actions).build();
        // The slot's notification may still show: gone first, or its buttons would answer `id`.
        if let Some((old, _)) =
            (self.types[slot].replace((id.clone(), actions))).filter(|(old, _)| old != id)
        {
            let _ = app
                .notification()
                .remove_active(vec![notification_id(&old.0)]);
        }
        let all = self.types.iter().flatten().map(|(_, t)| t.clone());
        app.notification().register_action_types(all.collect())?;
        Ok(kind)
    }

    /// `id`'s own slot, else a free one.
    fn slot(&mut self, id: &TransferId) -> usize {
        let mine =
            |t: &Option<(TransferId, ActionType)>| t.as_ref().is_some_and(|(of, _)| of == id);
        if let Some(slot) = (self.types.iter().position(mine))
            .or_else(|| self.types.iter().position(Option::is_none))
        {
            return slot;
        }
        if self.types.len() < ACTION_SLOTS {
            self.types.push(None);
            return self.types.len() - 1;
        }
        // A finished transfer's slot first: nothing closes those, so they pile up.
        let finished = |t: &Option<(TransferId, ActionType)>| {
            t.as_ref().is_some_and(|(_, t)| {
                (t.actions().first())
                    .is_some_and(|a| !matches!(tap_of(a.id()), Some(Tap::Answer(..)) | None))
            })
        };
        if let Some(slot) = self.types.iter().position(finished) {
            return slot;
        }
        // shortcut: past 16 offers shown at once, the slot taken loses its
        // notification (removed in `register`); a bigger count or an age
        // order if anyone gets there.
        self.next = (self.next + 1) % ACTION_SLOTS;
        self.next
    }

    fn free(&mut self, id: &TransferId) {
        for t in &mut self.types {
            if t.as_ref().is_some_and(|(of, _)| of == id) {
                *t = None;
            }
        }
    }
}

/// One notification per transfer: declining or undoing its offer, its name
/// question or its end replaces it in place. Never 1 to 3, the ids of Waft's
/// own Android notifications, nor `i32::MIN`, which has no positive twin.
fn notification_id(key: &str) -> i32 {
    match key
        .bytes()
        .fold(17i32, |h, b| h.wrapping_mul(31).wrapping_add(b.into()))
    {
        id @ (1..=3 | i32::MIN) => id.wrapping_add(4),
        id => id,
    }
}

fn pair_notification_id(id: &PairRequestId) -> i32 {
    notification_id(&format!("pair:{}", id.0))
}

/// What `action_id` asks for. `None` for a plain tap, and for a button an
/// older version showed, which named no question.
fn tap_of(action_id: &str) -> Option<Tap> {
    let (action, rest) = action_id.split_once(':')?;
    let id = || TransferId(rest.to_owned());
    let answer = match action {
        "resend" => return Some(Tap::Resend(id())),
        "show" => return Some(Tap::Show(id())),
        "details" => return Some(Tap::Details(id())),
        "accept" => QuestionAnswer::Accept,
        "decline" => QuestionAnswer::Decline,
        "undo" => QuestionAnswer::Undo,
        "keepBoth" => QuestionAnswer::KeepBoth,
        "replace" => QuestionAnswer::Replace,
        _ => return None,
    };
    let (question, id) = rest.split_once(':')?;
    let (id, question) = (TransferId(id.to_owned()), QuestionId(question.to_owned()));
    Some(Tap::Answer(id, question, answer))
}

fn run_jobs(app: AppHandle, jobs: mpsc::Receiver<Notification>) {
    #[cfg(target_os = "android")]
    {
        use tauri_plugin_notification::{Channel, Importance};
        // The plugin's default channel rings as an alarm; this one as a notification.
        let channel = Channel::builder(ANDROID_CHANNEL, "Transfers and requests")
            .importance(Importance::High)
            .vibration(true)
            .build();
        if let Err(err) = app.notification().create_channel(channel) {
            log::warn!("notification channel: {err}");
        }
    }
    let mut slots = ActionSlots::default();
    for note in jobs {
        show(&app, &mut slots, note);
    }
}

/// The channel core notifications use on Android.
#[cfg(target_os = "android")]
const ANDROID_CHANNEL: &str = "waft";

fn show(app: &AppHandle, slots: &mut ActionSlots, note: Notification) {
    let notifications = app.notification();
    match &note {
        Notification::OfferClosed { id } => {
            slots.free(id);
            let _ = notifications.remove_active(vec![notification_id(&id.0)]);
            return;
        }
        // Every Android button opens the app, whose sheet offers Undo; shown
        // here too, it would race the app coming up and stay behind.
        #[cfg(target_os = "android")]
        Notification::OfferDeclined { id, .. } => {
            slots.free(id);
            let _ = notifications.remove_active(vec![notification_id(&id.0)]);
            return;
        }
        Notification::PairClosed { id } => {
            let _ = notifications.remove_active(vec![pair_notification_id(id)]);
            return;
        }
        _ => {}
    }
    let (title, body) = notification_text::text(&note);
    let mut builder = notifications.builder().title(title).body(body);
    #[cfg(target_os = "android")]
    {
        builder = builder.icon("ic_stat_waft").channel_id(ANDROID_CHANNEL);
    }
    match &note {
        Notification::IncomingOffer { id, .. }
        | Notification::OfferDeclined { id, .. }
        | Notification::Received { alert: id, .. }
        | Notification::Sent { alert: id, .. }
        | Notification::SendEnded { id, .. }
        | Notification::TransferFailed { id, .. } => {
            builder = builder.id(notification_id(&id.0));
        }
        // A swipe can't lose it: the receive waits on it.
        Notification::ReceiveConflict { id, .. } => {
            builder = builder.id(notification_id(&id.0)).ongoing();
        }
        Notification::PairRequest { id, .. } => builder = builder.id(pair_notification_id(id)),
        _ => {}
    }
    if let Some((id, actions)) = buttons(&note) {
        match slots.register(app, id, actions) {
            Ok(kind) => builder = builder.action_type_id(kind),
            Err(err) => log::warn!("notification actions unavailable: {err}"),
        }
    }
    if let Err(err) = builder.show() {
        eprintln!("waft: notification failed: {err}");
    }
    #[cfg(target_os = "android")]
    crate::android::show_titles_when_locked();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What each of `note`'s buttons asks for, read back from its id alone.
    fn taps(note: &Notification) -> Vec<Tap> {
        let (_, actions) = buttons(note).unwrap();
        // Android reports a button with `notification: null`.
        let done = |a: &Action| -> tauri_plugin_notification::ActionPerformed {
            serde_json::from_value(serde_json::json!({
                "actionId": a.id(),
                "inputValue": null,
                "notification": null,
            }))
            .unwrap()
        };
        (actions.iter())
            .map(|a| tap_of(done(a).action_id()).unwrap())
            .collect()
    }

    #[test]
    fn every_button_names_its_transfer_and_question() {
        let t = |id: &str| TransferId(id.into());
        let q = |id: &str| QuestionId(id.into());
        let content = || waft_core::ContentSummary {
            kind: waft_core::ContentKind::File,
            count: 1,
            size: 1,
            names: vec![],
        };
        let offer = |id, question, drop_folder| Notification::IncomingOffer {
            id,
            question,
            from: waft_core::TransferPeer::Stranger { name: None },
            content: content(),
            instead_of: None,
            drop_folder,
        };
        // Two offers at once: each button reaches its own.
        for (id, question) in [("t1", "q1"), ("t2", "q2")] {
            assert_eq!(
                taps(&offer(t(id), q(question), None)),
                [QuestionAnswer::Accept, QuestionAnswer::Decline].map(|answer| Tap::Answer(
                    t(id),
                    q(question),
                    answer
                ))
            );
        }
        assert!(buttons(&offer(t("t1"), q("q1"), Some("Scans".into()))).is_none());
        let declined = Notification::OfferDeclined {
            id: t("t1"),
            question: q("q1"),
        };
        let undo = Tap::Answer(t("t1"), q("q1"), QuestionAnswer::Undo);
        assert_eq!(taps(&declined), [undo]);
        let conflict = Notification::ReceiveConflict {
            id: t("t1"),
            question: q("q3"),
            from: None,
            content: content(),
            names: vec!["a".into()],
        };
        assert_eq!(
            taps(&conflict),
            [QuestionAnswer::KeepBoth, QuestionAnswer::Replace].map(|answer| Tap::Answer(
                t("t1"),
                q("q3"),
                answer
            ))
        );
        let received = |saved| Notification::Received {
            id: t("new"),
            alert: t("first"),
            saved,
            from: None,
            content: content(),
            already_here: false,
        };
        let both = [Tap::Show(t("new")), Tap::Details(t("new"))];
        assert_eq!(taps(&received(true)), both);
        assert_eq!(taps(&received(false)), [Tap::Details(t("new"))]);
        assert_eq!(buttons(&received(true)).unwrap().0, &t("first"));
        let failed = |resend| Notification::TransferFailed {
            id: t("t1"),
            error: None,
            peer: None,
            resend,
        };
        let again = [Tap::Resend(t("t1")), Tap::Details(t("t1"))];
        assert_eq!(taps(&failed(true)), again);
        assert_eq!(taps(&failed(false)), [Tap::Details(t("t1"))]);
        let ended = |action| Notification::SendEnded {
            id: t("t1"),
            to: None,
            content: content(),
            results: vec![],
            action,
        };
        assert_eq!(taps(&ended(None)), [Tap::Details(t("t1"))]);
        for (action, label) in [
            (SendAction::RetryFailed, "Retry failed"),
            (SendAction::Check, "Check delivery"),
            (SendAction::SendAgain, "Send again"),
        ] {
            let note = ended(Some(action));
            assert_eq!(taps(&note), again);
            assert_eq!(buttons(&note).unwrap().1[0].title(), label);
        }
        // An older version's button named no question, so it answers none.
        for old in ["accept:t1", "replace:t1", "tap", "dismiss:t1"] {
            assert_eq!(tap_of(old), None);
        }
    }

    #[test]
    fn each_shown_notification_keeps_its_own_action_type() {
        let mut slots = ActionSlots::default();
        let take = |slots: &mut ActionSlots, id: &str| {
            let id = TransferId(id.into());
            let slot = slots.slot(&id);
            slots.types[slot] = Some((id, ActionType::builder("t").build()));
            slot
        };
        let (a, b) = (take(&mut slots, "a"), take(&mut slots, "b"));
        assert_ne!(a, b);
        // Declining replaces "a"'s buttons in its own slot.
        assert_eq!(take(&mut slots, "a"), a);
        // A slot is reused only once its notification went.
        slots.free(&TransferId("a".into()));
        assert_eq!(take(&mut slots, "c"), a);
        assert_eq!(take(&mut slots, "b"), b);
        // Full: a finished transfer's slot goes before any offer's.
        for n in 2..ACTION_SLOTS {
            take(&mut slots, &n.to_string());
        }
        let failed = TransferId("failed".into());
        let resend = Action::builder("resend:failed", "Send again").build();
        let r = slots.slot(&failed);
        slots.types[r] = Some((
            failed,
            ActionType::builder("t").actions(vec![resend]).build(),
        ));
        assert_eq!(take(&mut slots, "new"), r);
    }
}
