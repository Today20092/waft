//! OS notifications for core [`Notification`]s, and their buttons' answers.

use std::sync::{Arc, OnceLock, mpsc};

use tauri::AppHandle;
#[cfg(desktop)]
use tauri::Manager;
use tauri_plugin_notification::{Action, ActionType, NotificationExt};
use waft_core::{Core, Notification, PairRequestId, TransferId};

#[cfg(target_os = "android")]
use crate::android as mobile;
#[cfg(target_os = "ios")]
use crate::ios as mobile;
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

/// Lets an offer's notification answer it: its buttons accept or decline (and
/// then undo), and a tap opens the window, where the offer's sheet waits. A
/// receive's name question is answered the same way. A failed send's button
/// sends it again to whoever missed it. Set up before the core starts, which
/// fills `core`: desktop shows buttons only once something listens for them.
pub fn answer_from_notifications(app: &AppHandle, core: Arc<OnceLock<Arc<Core>>>) {
    let handle = app.clone();
    let result = app.notification().on_action(move |done| {
        if done.action_id() == "tap" {
            return crate::show_main(&handle);
        }
        // A button from before the core started: the window has the answer.
        let Some(core) = core.get() else {
            return crate::show_main(&handle);
        };
        if let Some(id) = done.action_id().strip_prefix("resend:") {
            let (core, handle, id) = (core.clone(), handle.clone(), TransferId(id.to_owned()));
            tauri::async_runtime::spawn(async move {
                if let Err(err) = core.resend(&id, None).await {
                    // Files gone, say: the app's History row says so and offers a fix.
                    log::info!("send again from a notification: {err}");
                    crate::show_main(&handle);
                }
            });
            return;
        }
        let Some((id, button)) = offer_answer(done.action_id()) else {
            return;
        };
        let result = match button {
            Button::Accept => core.respond_to_offer(&id, true),
            Button::Decline => core.respond_to_offer(&id, false),
            Button::Undo => core.undo_decline(&id),
            Button::KeepBoth => core.resolve_conflict(&id, false),
            Button::Replace => core.resolve_conflict(&id, true),
        };
        // Answered in the app first, or the sender gave up: the window says what is left.
        if let Err(err) = result {
            log::info!("offer from a notification: {err}");
            crate::show_main(&handle);
        }
    });
    if let Err(err) = result {
        log::warn!("notification actions unavailable: {err}");
    }
}

/// The buttons of `note`'s notification and the transfer they answer. Each
/// names it in its own action id: Android's plugin reports a tapped button
/// without its notification.
fn buttons(note: &Notification) -> Option<(&TransferId, Vec<Action>)> {
    let button =
        |action: &str, id: &TransferId, title| Action::builder(format!("{action}:{}", id.0), title);
    Some(match note {
        // A tap opens the app instead: accepting lets the folder's later sends
        // in unasked, which the offer's sheet explains.
        Notification::IncomingOffer {
            drop_folder: Some(_),
            ..
        } => return None,
        Notification::IncomingOffer { id, instead_of, .. } => {
            let (accept, decline) = notification_text::offer_actions(instead_of.is_some());
            let decline = button("decline", id, decline).destructive(true);
            (
                id,
                vec![button("accept", id, accept).build(), decline.build()],
            )
        }
        Notification::OfferDeclined { id } => (
            id,
            vec![button("undo", id, notification_text::undo()).build()],
        ),
        Notification::ReceiveConflict { id, .. } => {
            let (keep_both, replace) = notification_text::conflict_actions();
            // Writes over files, so not from a locked screen (iOS; on Android
            // every button opens the app, which asks to unlock first). Not
            // also destructive: the plugin's iOS options would drop the unlock.
            let replace = button("replace", id, replace).requires_authentication(true);
            (
                id,
                vec![button("keepBoth", id, keep_both).build(), replace.build()],
            )
        }
        Notification::TransferFailed {
            resend: Some(id), ..
        }
        | Notification::SendEnded {
            id, resend: true, ..
        } => (
            id,
            vec![button("resend", id, notification_text::send_again()).build()],
        ),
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
        // A failed send's slot first: nothing closes those, so they pile up.
        let resend = |t: &Option<(TransferId, ActionType)>| {
            t.as_ref().is_some_and(|(_, t)| {
                (t.actions().first()).is_some_and(|a| a.id().starts_with("resend:"))
            })
        };
        if let Some(slot) = self.types.iter().position(resend) {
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

/// One notification per offer, and so per receive: declining or undoing, or
/// its name question, replaces it in place. Never 1 to 3, the ids of Waft's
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

#[derive(Debug, PartialEq)]
enum Button {
    Accept,
    Decline,
    Undo,
    KeepBoth,
    Replace,
}

/// The offer a button answers, and how.
fn offer_answer(action_id: &str) -> Option<(TransferId, Button)> {
    let (action, id) = action_id.split_once(':')?;
    let button = match action {
        "accept" => Button::Accept,
        "decline" => Button::Decline,
        "undo" => Button::Undo,
        "keepBoth" => Button::KeepBoth,
        "replace" => Button::Replace,
        _ => return None,
    };
    Some((TransferId(id.to_owned()), button))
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
        Notification::OfferDeclined { id } => {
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
    // The user is looking at the app; the UI already shows it.
    #[cfg(mobile)]
    let focused = mobile::is_foreground();
    #[cfg(desktop)]
    let focused = app
        .get_webview_window("main")
        .and_then(|w| Some(w.is_visible().ok()? && w.is_focused().ok()?))
        .unwrap_or(false);
    if focused {
        return;
    }
    let (title, body) = notification_text::text(&note);
    let mut builder = notifications.builder().title(title).body(body);
    #[cfg(target_os = "android")]
    {
        builder = builder.icon("ic_stat_waft").channel_id(ANDROID_CHANNEL);
    }
    match &note {
        Notification::IncomingOffer { id, .. }
        | Notification::OfferDeclined { id }
        | Notification::SendEnded { id, .. }
        | Notification::TransferFailed {
            resend: Some(id), ..
        } => {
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
    mobile::show_titles_when_locked();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_notification_button_names_its_offer() {
        // Android reports a button with `notification: null`.
        let done: tauri_plugin_notification::ActionPerformed =
            serde_json::from_value(serde_json::json!({
                "actionId": "accept:t1",
                "inputValue": null,
                "notification": null,
            }))
            .unwrap();
        let t1 = TransferId("t1".into());
        assert_eq!(
            offer_answer(done.action_id()),
            Some((t1.clone(), Button::Accept))
        );
        assert_eq!(
            offer_answer("decline:t1"),
            Some((t1.clone(), Button::Decline))
        );
        assert_eq!(offer_answer("undo:t1"), Some((t1.clone(), Button::Undo)));
        assert_eq!(
            offer_answer("keepBoth:t1"),
            Some((t1.clone(), Button::KeepBoth))
        );
        assert_eq!(offer_answer("replace:t1"), Some((t1, Button::Replace)));
        assert_eq!(offer_answer("tap"), None);
        assert_eq!(offer_answer("dismiss:t1"), None);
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
        // Full: a failed send's slot goes before any offer's.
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
