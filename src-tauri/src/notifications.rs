//! OS notifications for core [`Notification`]s, and their buttons' answers.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock, mpsc};

use tauri::AppHandle;
use tauri_plugin_notification::Action;
#[cfg(desktop)]
use tauri_plugin_notification::{ActionType, NotificationExt};

#[cfg(target_os = "macos")]
mod mac;
#[cfg(any(mobile, target_os = "macos", test))]
pub(crate) mod mobile;
use waft_core::{Core, Notification, QuestionAnswer, QuestionId, TransferId};

use crate::notification_text;
#[cfg(desktop)]
use waft_core::PairRequestId;

/// The tag is stable across a batch. Every body tap targets the latest row.
fn destination(note: &Notification) -> (String, String) {
    use Notification::*;
    match note {
        Clear => (String::new(), String::new()),
        PairRequest { id, .. } | PairClosed { id } => {
            (format!("pair:{}", id.0), format!("prompt:pair:{}", id.0))
        }
        MyDeviceRequest { id, .. } | MyDeviceClosed { id } => {
            (format!("device:{}", id.0), "people".into())
        }
        Received { alert, id, .. } | Sent { alert, id, .. } => {
            (format!("transfer:{}", alert.0), format!("details:{}", id.0))
        }
        Sending { id, .. } | TransferFailed { id, .. } | SendEnded { id, .. } => {
            (format!("transfer:{}", id.0), format!("details:{}", id.0))
        }
        IncomingOffer { id, .. } | OfferClosed { id } | OfferDeclined { id, .. } => (
            format!("transfer:{}", id.0),
            format!("prompt:offer:{}", id.0),
        ),
        ReceiveConflict { id, .. } => (
            format!("transfer:{}", id.0),
            format!("prompt:conflict:{}", id.0),
        ),
    }
}

/// One queued change per tag. A privacy reset supersedes *all* pending
/// posts, including results already waiting behind a slow OS call.
#[derive(Default)]
struct Pending {
    order: VecDeque<String>,
    latest: HashMap<String, Notification>,
}
impl Pending {
    fn push(&mut self, note: Notification) {
        if matches!(note, Notification::Clear) {
            *self = Self::default();
        }
        let (tag, _) = destination(&note);
        if self.latest.insert(tag.clone(), note).is_none() {
            self.order.push_back(tag);
        }
    }
    fn pop(&mut self) -> Option<Notification> {
        self.latest.remove(&self.order.pop_front()?)
    }
}

/// Never block a core task on a native call. One wake drains all ready tags.
pub struct Notifier {
    pending: Arc<Mutex<Pending>>,
    wake: mpsc::SyncSender<()>,
}
impl Notifier {
    pub fn start(app: AppHandle) -> Self {
        let (wake, rx) = mpsc::sync_channel(1);
        let pending = Arc::new(Mutex::new(Pending::default()));
        let reader = pending.clone();
        std::thread::spawn(move || {
            let jobs = std::iter::from_fn(move || {
                loop {
                    if let Some(note) = reader.lock().unwrap_or_else(|e| e.into_inner()).pop() {
                        return Some(note);
                    }
                    rx.recv().ok()?;
                }
            });
            run_jobs(app, jobs);
        });
        Self { pending, wake }
    }
    pub fn show(&self, note: Notification) {
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(note);
        let _ = self.wake.try_send(());
    }
}

/// What a tap on a notification or one of its buttons asks for.
#[derive(Debug, PartialEq)]
enum Tap {
    People,
    Prompt(String),
    /// The question it was shown for, which the core checks is still open.
    Answer(TransferId, QuestionId, QuestionAnswer),
    /// Does what a send's notification offered: retry, check or send again.
    Resend(TransferId),
    /// Stops a send.
    Cancel(TransferId),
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
#[cfg(desktop)]
pub fn answer_from_notifications(app: &AppHandle, core: Arc<OnceLock<Arc<Core>>>) {
    #[cfg(target_os = "macos")]
    if crate::permissions::macos::bundled() {
        return mac::listen(app.clone(), core);
    }
    let handle = app.clone();
    let result = app.notification().on_action(move |done| {
        if done.action_id() == "dismiss" {
            return;
        }

        let shown = done.notification().map(|n| n.id());
        let finished = |core: &Core| {
            let mut rows = core.history().into_iter().map(|row| row.id);
            rows.find(|id| shown == Some(notification_id(&id.0)))
        };
        let tap = tap_of(done.action_id())
            .or_else(|| body_tap(done))
            .or_else(|| core.get().and_then(|c| finished(c)).map(Tap::Details));
        let tap = tap.or_else(|| {
            let contacts = core.get()?.contacts();
            contacts
                .iter()
                .any(|c| shown == Some(notification_id(&format!("device:{}", c.id.0))))
                .then_some(Tap::People)
        });
        dispatch(&handle, core.get(), tap);
    });
    if let Err(err) = result {
        log::warn!("notification actions unavailable: {err}");
    }
}

#[cfg(desktop)]
fn body_tap(done: &tauri_plugin_notification::ActionPerformed) -> Option<Tap> {
    let action = done.notification()?.extra().get("waftTap")?.as_str()?;
    tap_of(action).filter(|t| matches!(t, Tap::Details(_) | Tap::Prompt(_) | Tap::People))
}

fn dispatch(handle: &AppHandle, core: Option<&Arc<Core>>, tap: Option<Tap>) {
    match (tap, core) {
        (Some(Tap::Prompt(key)), _) => {
            crate::external::offer_link(Some(handle), format!("waft://prompt#{key}"));
            crate::show_main(handle);
        }
        (Some(Tap::People), _) => {
            crate::external::offer_link(Some(handle), "waft://people".into());
            crate::show_main(handle);
        }
        (Some(Tap::Answer(id, question, answer)), Some(core)) => {
            // Answered in the app first, or the sender gave up: the window says what is left.
            if let Err(err) = core.answer_question(&id, &question, answer) {
                log::info!("an old notification changed nothing: {err}");
                show_details(handle, &id);
            } else if cfg!(mobile)
                && matches!(answer, QuestionAnswer::Decline | QuestionAnswer::Undo)
            {
                // The phone opens Waft on a button tap. Keep this offer's
                // five-second Undo in front, even with other sheets waiting.
                crate::external::offer_link(Some(handle), format!("waft://prompt#offer:{}", id.0));
            } else if cfg!(mobile) {
                // The button opened Waft: at the receive it let go on.
                show_details(handle, &id);
            }
        }
        (Some(Tap::Resend(id)), Some(core)) => {
            let (core, handle) = (core.clone(), handle.clone());
            tauri::async_runtime::spawn(async move {
                let acted = core.act_on_send(&id).await;
                if let Err(err) = &acted {
                    // Files gone, or no answer: the app's History row says so and offers a fix.
                    log::info!("acting on a send from its notification: {err}");
                }
                // A phone's button opened Waft, so it shows how that goes.
                if acted.is_err() || cfg!(mobile) {
                    show_details(&handle, &id);
                }
            });
        }
        (Some(Tap::Cancel(id)), Some(core)) => {
            // Already sent: its History row says so.
            let cancelled = core.cancel_announced(&id);
            if let Err(err) = &cancelled {
                log::info!("an old notification cancelled nothing: {err}");
            }
            if cancelled.is_err() || cfg!(mobile) {
                show_details(handle, &id);
            }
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
        (Some(Tap::Details(id) | Tap::Resend(id) | Tap::Show(id) | Tap::Cancel(id)), _) => {
            show_details(handle, &id);
        }
        // A plain tap, or a button from before the core started: the window has the answer.
        (None | Some(Tap::Answer(..)), _) => crate::show_main(handle),
    }
}

/// Brings the app up at `id`'s History row.
fn show_details(app: &AppHandle, id: &TransferId) {
    crate::external::offer_link(Some(app), format!("waft://history#{}", id.0));
    crate::show_main(app);
}

/// The buttons of `note`'s notification and the transfer it is filed under.
/// Each action id names what it answers. [`tap_of`] reads them back.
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
        Notification::Sending { id, .. } => {
            let cancel = button("cancel", id, notification_text::cancel());
            (id, vec![cancel.build()])
        }
        Notification::TransferFailed { id, action, .. }
        | Notification::SendEnded { id, action, .. } => {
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
#[cfg(desktop)]
const ACTION_SLOTS: usize = 16;

/// Desktop action types. Reuse a slot only once its notification is gone.
#[cfg(desktop)]
#[derive(Default)]
struct ActionSlots {
    types: Vec<Option<(TransferId, ActionType)>>,
    next: usize,
}

#[cfg(desktop)]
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
#[cfg(desktop)]
fn notification_id(key: &str) -> i32 {
    match key
        .bytes()
        .fold(17i32, |h, b| h.wrapping_mul(31).wrapping_add(b.into()))
    {
        id @ (1..=3 | i32::MIN) => id.wrapping_add(4),
        id => id,
    }
}

#[cfg(desktop)]
fn pair_notification_id(id: &PairRequestId) -> i32 {
    notification_id(&format!("pair:{}", id.0))
}

/// What `action_id` asks for. `None` for a plain tap, and for a button an
/// older version showed, which named no question.
fn tap_of(action_id: &str) -> Option<Tap> {
    if action_id == "people" {
        return Some(Tap::People);
    }
    let (action, rest) = action_id.split_once(':')?;
    let id = || TransferId(rest.to_owned());
    let answer = match action {
        "prompt" => return Some(Tap::Prompt(rest.into())),
        "resend" => return Some(Tap::Resend(id())),
        "cancel" => return Some(Tap::Cancel(id())),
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

// The phone can send taps before Core has started. One wake drains
// the batch in order. Multiple copies of the same pending action need
// only one answer, even when the process is stalled during startup.
#[cfg(any(mobile, test))]
#[derive(Default)]
pub struct Taps {
    pending: Mutex<Vec<String>>,
    ready: tokio::sync::Notify,
}

#[cfg(any(mobile, test))]
static TAPS: OnceLock<Taps> = OnceLock::new();

#[cfg(any(mobile, test))]
pub fn listen() -> &'static Taps {
    TAPS.get_or_init(Taps::default)
}

#[cfg(any(mobile, test))]
pub fn tapped(action: String) {
    let taps = listen();
    let mut pending = taps.pending.lock().unwrap_or_else(|e| e.into_inner());
    if !pending.contains(&action) {
        pending.push(action);
        taps.ready.notify_one();
    }
}

#[cfg(any(mobile, test))]
impl Taps {
    async fn next(&self) -> Vec<String> {
        self.ready.notified().await;
        std::mem::take(&mut *self.pending.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

#[cfg(mobile)]
pub fn answer_mobile(app: AppHandle, core: Arc<Core>, taps: &'static Taps) {
    tauri::async_runtime::spawn(async move {
        loop {
            for action in taps.next().await {
                dispatch(&app, Some(&core), tap_of(&action));
            }
        }
    });
}

#[cfg(mobile)]
fn run_jobs(_app: AppHandle, jobs: impl Iterator<Item = Notification>) {
    #[cfg(target_os = "android")]
    use crate::android as phone;
    #[cfg(target_os = "ios")]
    use crate::ios as phone;
    for note in jobs {
        if let Err(err) = phone::notification(mobile::notice(&note)) {
            log::warn!("notification: {err}");
        }
    }
}

#[cfg(desktop)]
fn run_jobs(app: AppHandle, jobs: impl Iterator<Item = Notification>) {
    #[cfg(target_os = "macos")]
    if crate::permissions::macos::bundled() {
        return jobs.for_each(|note| mac::show(mobile::notice(&note)));
    }
    let mut slots = ActionSlots::default();
    for note in jobs {
        show(&app, &mut slots, note);
    }
}

#[cfg(desktop)]
fn show(app: &AppHandle, slots: &mut ActionSlots, note: Notification) {
    let notifications = app.notification();
    match &note {
        Notification::Clear => {
            *slots = ActionSlots::default();
            let _ = notifications.remove_all_active();
            return;
        }
        Notification::OfferClosed { id } => {
            slots.free(id);
            let _ = notifications.remove_active(vec![notification_id(&id.0)]);
            return;
        }
        Notification::MyDeviceClosed { id } => {
            let _ = notifications.remove_active(vec![notification_id(&format!("device:{}", id.0))]);
            return;
        }
        Notification::PairClosed { id } => {
            let _ = notifications.remove_active(vec![pair_notification_id(id)]);
            return;
        }
        _ => {}
    }
    let (title, body) = notification_text::text(&note);
    let mut builder = notifications
        .builder()
        .title(title)
        .body(body)
        .extra("waftTap", destination(&note).1);
    match &note {
        Notification::IncomingOffer { id, .. }
        | Notification::OfferDeclined { id, .. }
        | Notification::Received { alert: id, .. }
        | Notification::Sending { id, .. }
        | Notification::Sent { alert: id, .. }
        | Notification::SendEnded { id, .. }
        | Notification::TransferFailed { id, .. } => {
            builder = builder.id(notification_id(&id.0));
        }
        // A swipe can't lose it: the receive waits on it.
        Notification::ReceiveConflict { id, .. } => {
            builder = builder.id(notification_id(&id.0)).ongoing();
        }
        Notification::MyDeviceRequest { id, .. } => {
            builder = builder.id(notification_id(&format!("device:{}", id.0)))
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use waft_core::SendAction;

    #[test]
    fn queued_updates_keep_only_the_latest_and_hide_names_discards_the_backlog() {
        let mut pending = Pending::default();
        let sent = |id: &str| Notification::Sent {
            id: TransferId(id.into()),
            alert: TransferId("first".into()),
            to: None,
            content: waft_core::ContentSummary {
                kind: waft_core::ContentKind::File,
                count: 2,
                size: 10,
                names: vec![id.into()],
            },
        };
        for n in 0..500 {
            pending.push(sent(&n.to_string()));
        }
        assert_eq!(pending.pop(), Some(sent("499")));
        assert_eq!(pending.pop(), None);
        pending.push(sent("secret"));
        pending.push(Notification::Clear);
        assert_eq!(pending.pop(), Some(Notification::Clear));
        assert_eq!(pending.pop(), None);
    }

    #[cfg(desktop)]
    #[test]
    fn desktop_body_uses_the_displayed_row_and_question() {
        let id = |s: &str| TransferId(s.into());
        let body = |note| {
            let (_, tap) = destination(&note);
            let done=serde_json::from_value(serde_json::json!({
                "actionId":"default", "notification":{"id":notification_id("first"),"extra":{"waftTap":tap}}
            })).unwrap();
            body_tap(&done)
        };
        let note = Notification::Sent {
            id: id("second"),
            alert: id("first"),
            to: None,
            content: waft_core::ContentSummary {
                kind: waft_core::ContentKind::File,
                count: 2,
                size: 10,
                names: vec!["second.pdf".into()],
            },
        };
        assert_eq!(body(note), Some(Tap::Details(id("second"))));
        assert_eq!(
            body(Notification::PairRequest {
                id: PairRequestId("b".into()),
                name: "Sam".into()
            }),
            Some(Tap::Prompt("pair:b".into()))
        );
        assert_eq!(
            body(Notification::OfferDeclined {
                id: id("a"),
                question: QuestionId("q".into())
            }),
            Some(Tap::Prompt("offer:a".into()))
        );
    }

    /// What each of `note`'s buttons asks for, read back from its id alone.
    fn taps(note: &Notification) -> Vec<Tap> {
        let (_, actions) = buttons(note).unwrap();
        // Buttons also work without the OS returning notification metadata.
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

    #[tokio::test]
    async fn taps_wait_for_startup_in_order_and_are_consumed_once() {
        let taps = listen();
        tapped("accept:q1:a".into());
        tapped("accept:q1:a".into());
        tapped("decline:q2:b".into());
        let mut pending = taps.next().await.into_iter();
        for (id, q, answer) in [
            ("a", "q1", QuestionAnswer::Accept),
            ("b", "q2", QuestionAnswer::Decline),
        ] {
            assert_eq!(
                tap_of(&pending.next().unwrap()),
                Some(Tap::Answer(
                    TransferId(id.into()),
                    QuestionId(q.into()),
                    answer
                ))
            );
        }
        assert!(pending.next().is_none());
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
        let failed = |action: Option<SendAction>| Notification::TransferFailed {
            id: t("t1"),
            error: None,
            peer: None,
            sending: true,
            action,
        };
        let again = [Tap::Resend(t("t1")), Tap::Details(t("t1"))];
        assert_eq!(taps(&failed(Some(SendAction::SendAgain))), again);
        assert_eq!(taps(&failed(None)), [Tap::Details(t("t1"))]);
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
            let note = failed(Some(action));
            assert_eq!(buttons(&note).unwrap().1[0].title(), label);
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
