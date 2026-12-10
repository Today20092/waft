//! Words a core [`Notification`] for the desktop and Android shells, with the
//! same strings the UI uses (`src/i18n`).

use std::sync::OnceLock;

use serde_json::Value;
use waft_core::{CoreError, Holding, Notification};

/// English: the fallback, and so far the only language.
const EN: &str = include_str!("../../src/i18n/notify.en.json");

fn en() -> &'static Value {
    static PARSED: OnceLock<Value> = OnceLock::new();
    PARSED.get_or_init(|| serde_json::from_str(EN).unwrap_or_default())
}

fn t(key: &str) -> String {
    en()[key].as_str().unwrap_or(key).to_owned()
}

/// `key`'s `one` or `other` form, with `{count}` filled in.
fn plural(key: &str, count: usize) -> String {
    let form = if count == 1 { "one" } else { "other" };
    let message = en()[key][form].as_str().unwrap_or_default();
    message.replace("{count}", &count.to_string())
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// The labels of an offer notification's buttons: accept, decline. A held
/// send for another of my devices says take it here, leave it.
pub fn offer_actions(instead_of: bool) -> (String, String) {
    if instead_of {
        (t("incomingRequest.takeHere"), t("incomingRequest.leaveIt"))
    } else {
        (t("notify.accept"), t("notify.decline"))
    }
}

/// The labels of a conflict notification's buttons, safe one first: keep both, replace.
pub fn conflict_actions() -> (String, String) {
    (t("receiveScreen.keepBoth"), t("receiveScreen.replace"))
}

/// The label of a failed send's button.
pub fn send_again() -> String {
    t("notify.sendAgain")
}

/// The label of a declined offer's Undo button.
pub fn undo() -> String {
    t("notify.undo")
}

/// The title of the notification shown while transfers run: `sending` is
/// `None` when both ways run, `name` the one peer when there is one. Its body
/// is [`progress_body`].
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub fn progress_title(sending: Option<bool>, name: Option<&str>) -> String {
    match (sending, name) {
        (None, _) => t("notify.sendingAndReceiving"),
        (Some(true), Some(name)) => t("notify.sendingTo").replace("{name}", name),
        (Some(false), Some(name)) => t("notify.receivingFrom").replace("{name}", name),
        (Some(true), None) => t("notify.sending"),
        (Some(false), None) => t("notify.receiving"),
    }
}

/// The tray's labels: open, quit.
#[cfg_attr(mobile, allow(dead_code))]
pub fn tray_actions() -> (String, String) {
    (t("tray.open"), t("tray.quit"))
}

/// What Quit asks while something is running.
#[cfg_attr(mobile, allow(dead_code))]
pub struct QuitBusy {
    pub title: String,
    pub body: String,
    pub quit: String,
    pub cancel: String,
}

#[cfg_attr(mobile, allow(dead_code))]
pub fn quit_busy_text() -> QuitBusy {
    QuitBusy {
        title: t("tray.quitBusy.title"),
        body: t("tray.quitBusy.body"),
        quit: t("tray.quitBusy.quit"),
        cancel: t("tray.quitBusy.cancel"),
    }
}

/// The tray's status line: what this desktop holds for others (ADR 0013), or
/// that its folder is gone while holding is on. `None` when there's nothing to say.
#[cfg_attr(mobile, allow(dead_code))]
pub fn tray_status(holding: &Holding, holding_on: bool) -> Option<String> {
    if holding.folder_missing && holding_on {
        return Some(t("tray.folderMissing"));
    }
    if holding.items.is_empty() {
        return None;
    }
    let size: u64 = holding.items.iter().map(|h| h.size).sum();
    Some(plural("tray.holding", holding.items.len()).replace("{size}", &file_size(size)))
}

/// `12 MB of 40 MB`, in the units the app shows.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub fn progress_body(done: u64, total: u64) -> String {
    t("notify.progress")
        .replace("{done}", &file_size(done))
        .replace("{total}", &file_size(total))
}

/// 1536 -> "1.5 KB", as `formatFileSize` in `src/lib/format.ts`.
fn file_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    match unit {
        0 => format!("{value:.0} B"),
        _ if value < 10.0 => format!("{value:.1} {}", UNITS[unit]),
        _ => format!("{value:.0} {}", UNITS[unit]),
    }
}

/// The title and body to show. Each message has at most one placeholder, so a
/// peer's name is never read as another one.
pub fn text(note: &Notification) -> (String, String) {
    let items = |count: u32| plural("notify.items", count as usize);
    match note {
        Notification::IncomingOffer {
            name,
            count,
            instead_of,
            drop_folder,
            ..
        } => {
            let name = name.clone().unwrap_or_else(|| t("notify.nearbyDevice"));
            match (instead_of, drop_folder) {
                (Some(device), _) => (
                    t("incomingRequest.insteadOf").replace("{device}", device),
                    items(*count),
                ),
                // Accepting lets the folder's later sends in unasked, so it says so.
                (None, Some(folder)) => (
                    t("notify.dropFolder.title").replace("{name}", &name),
                    t("notify.dropFolder.body").replace("{folder}", folder),
                ),
                (None, None) => (
                    t("notify.incomingOffer.title").replace("{name}", &name),
                    items(*count),
                ),
            }
        }
        Notification::OfferDeclined { .. } => (
            t("notify.offerDeclined.title"),
            t("notify.offerDeclined.body"),
        ),
        // Never shown: they take a notification away.
        Notification::OfferClosed { .. } | Notification::PairClosed { .. } => {
            (String::new(), String::new())
        }
        Notification::ReceiveConflict { name, names, .. } => {
            let title = match name {
                Some(name) => t("notify.conflict.title").replace("{name}", name),
                None => t("receiveScreen.conflictTitle"),
            };
            // The first two; the receive screen shows the rest.
            let mut listed = names.iter().take(2).cloned().collect::<Vec<_>>().join(", ");
            if names.len() > 2 {
                listed = format!(
                    "{listed} {}",
                    plural("receiver.conflictsMore", names.len() - 2)
                );
            }
            (title, t("notify.conflict.body").replace("{names}", &listed))
        }
        Notification::PairRequest { name, .. } => (
            t("notify.pairRequest.title"),
            t("notify.pairRequest.body").replace("{name}", name),
        ),
        Notification::Received {
            count,
            already_here,
        } => {
            let title = if *already_here {
                t("notify.alreadyHere")
            } else {
                t("notify.received.title")
            };
            (title, items(*count))
        }
        Notification::Sent { count } => (t("notify.sent.title"), items(*count)),
        Notification::TransferFailed { error, .. } => {
            let none = (None, "");
            let (key, (var, value)) = match error {
                CoreError::NotFound { what } => ("notFound", (Some("{what}"), what.as_str())),
                CoreError::InvalidInput { reason } => {
                    ("invalidInput", (Some("{reason}"), reason.as_str()))
                }
                CoreError::Unimplemented { feature } => {
                    ("unimplemented", (Some("{feature}"), feature.as_str()))
                }
                CoreError::Storage { reason } => ("storage", (Some("{reason}"), reason.as_str())),
                CoreError::Network { reason } => ("network", (Some("{reason}"), reason.as_str())),
                CoreError::Platform { reason } => ("platform", (Some("{reason}"), reason.as_str())),
                CoreError::NotPairable => ("notPairable", none),
                CoreError::PinRequired => ("pinRequired", none),
                CoreError::Busy => ("busy", none),
                CoreError::WrongCode => ("wrongCode", none),
                CoreError::FilesGone => ("filesGone", none),
                CoreError::LinkExpired => ("linkExpired", none),
            };
            // The same sentence as the app's toasts (`describeError`).
            let body = t(&format!("error.{key}"));
            let body = match var {
                Some(var) => body.replace(var, value),
                None => body,
            };
            (t("notify.transferFailed.title"), capitalize(&body))
        }
    }
}

#[cfg(test)]
mod tests {
    use waft_core::{
        CoreError, HeldFor, HeldSend, Holding, Notification, PairRequestId, TransferId,
    };

    use super::{conflict_actions, offer_actions, quit_busy_text, text, tray_actions, tray_status};

    #[test]
    fn quit_asks_in_words() {
        let text = quit_busy_text();
        assert_eq!(text.title, "Quit Waft?");
        assert_eq!(
            (text.quit.as_str(), text.cancel.as_str()),
            ("Quit", "Keep open")
        );
    }

    #[test]
    fn tray_says_what_is_held() {
        let held = |size| HeldSend {
            id: "h".into(),
            from_device: "a".into(),
            for_device: "b".into(),
            size,
            expires_at_ms: 0,
            group: HeldFor::MyDevices,
            copies: vec![],
        };
        let holding = |items: Vec<HeldSend>, folder_missing| Holding {
            available: true,
            items,
            used_bytes: 0,
            max_limit_bytes: None,
            folder_missing,
        };
        assert_eq!(tray_actions(), ("Open Waft".into(), "Quit Waft".into()));
        assert_eq!(tray_status(&holding(vec![], false), true), None);
        assert_eq!(
            tray_status(&holding(vec![held(25_165_824)], false), true).as_deref(),
            Some("Holding 1 send (24 MB)")
        );
        assert_eq!(
            tray_status(&holding(vec![held(100 << 20), held(40 << 20)], false), true).as_deref(),
            Some("Holding 2 sends (140 MB)")
        );
        assert_eq!(
            tray_status(&holding(vec![held(1)], true), true).as_deref(),
            Some("Held folder unavailable")
        );
        // Holding off: a missing folder doesn't matter, and there's nothing held.
        assert_eq!(tray_status(&holding(vec![], true), false), None);
    }

    #[test]
    fn every_key_is_worded_from_the_ui_strings() {
        assert_eq!(offer_actions(false), ("Accept".into(), "Decline".into()));
        assert_eq!(
            offer_actions(true),
            ("Take it here".into(), "Leave it".into())
        );
        assert_eq!(conflict_actions(), ("Keep both".into(), "Replace".into()));
        assert_eq!(super::undo(), "Undo");
        assert_eq!(
            super::progress_title(Some(true), Some("Desk")),
            "Sending to Desk"
        );
        assert_eq!(
            super::progress_title(Some(false), Some("{name}")),
            "Receiving from {name}"
        );
        assert_eq!(super::progress_title(Some(false), None), "Receiving");
        assert_eq!(
            super::progress_title(None, Some("Desk")),
            "Sending and receiving"
        );
        assert_eq!(super::progress_body(0, 1536), "0 B of 1.5 KB");
        assert_eq!(
            super::progress_body(61_865_984, 300_000_000),
            "59 MB of 286 MB"
        );
        let failed = |error| Notification::TransferFailed {
            error,
            resend: None,
        };
        let reason = || "why".to_owned();
        let offer = |name: Option<&str>, instead_of: Option<&str>, folder: Option<&str>| {
            Notification::IncomingOffer {
                id: TransferId("t".into()),
                name: name.map(Into::into),
                count: 1,
                instead_of: instead_of.map(Into::into),
                drop_folder: folder.map(Into::into),
            }
        };
        for (note, title, body) in [
            (
                offer(Some("Sam"), None, None),
                "Sam wants to send you files",
                "1 item",
            ),
            (
                offer(None, None, None),
                "A nearby device wants to send you files",
                "1 item",
            ),
            (
                offer(Some("Sam"), Some("{name}'s phone"), None),
                "A send for {name}'s phone is waiting. Take it here instead?",
                "1 item",
            ),
            (
                offer(None, None, Some("{name}")),
                "A nearby device wants to keep sending you files",
                "From {name}. Open Waft to choose: accepting lets its later files arrive without asking.",
            ),
            (
                Notification::OfferDeclined {
                    id: TransferId("t".into()),
                },
                "Declined",
                "The sender is told in a few seconds.",
            ),
            (
                // A peer's name is text, never a template.
                Notification::PairRequest {
                    id: PairRequestId("p".into()),
                    name: "{name} {count}".into(),
                },
                "Pair request",
                "{name} {count} wants to pair with this device",
            ),
            (
                Notification::ReceiveConflict {
                    id: TransferId("t".into()),
                    name: Some("Sam".into()),
                    names: vec![
                        "a.jpg".into(),
                        "b.jpg".into(),
                        "c.jpg".into(),
                        "d.jpg".into(),
                    ],
                },
                "Sam is sending files with the same names as yours",
                "a.jpg, b.jpg and 2 more. The receive waits until you choose.",
            ),
            (
                // A file's name is text, never a template.
                Notification::ReceiveConflict {
                    id: TransferId("t".into()),
                    name: None,
                    names: vec!["{names}.txt".into()],
                },
                "Some files already exist",
                "{names}.txt. The receive waits until you choose.",
            ),
            (
                Notification::Received {
                    count: 0,
                    already_here: false,
                },
                "Received",
                "0 items",
            ),
            (
                Notification::Received {
                    count: 2,
                    already_here: true,
                },
                "Already on this device",
                "2 items",
            ),
            (Notification::Sent { count: 1 }, "Sent", "1 item"),
            (
                failed(CoreError::NotFound { what: reason() }),
                "Transfer failed",
                "The why no longer exists.",
            ),
            (
                failed(CoreError::InvalidInput { reason: reason() }),
                "Transfer failed",
                "Why",
            ),
            (
                failed(CoreError::Unimplemented { feature: reason() }),
                "Transfer failed",
                "Why isn't available yet.",
            ),
            (
                failed(CoreError::Storage { reason: reason() }),
                "Transfer failed",
                "Couldn't save: why",
            ),
            (
                failed(CoreError::Network { reason: reason() }),
                "Transfer failed",
                "Network problem: why",
            ),
            (
                failed(CoreError::Platform { reason: reason() }),
                "Transfer failed",
                "Device problem: why",
            ),
        ] {
            assert_eq!(text(&note), (title.to_owned(), body.to_owned()), "{note:?}");
        }
    }
}
