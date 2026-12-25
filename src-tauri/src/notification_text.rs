//! The shell's own words: a notification's buttons, the tray and its dialogs.
//! A notification's title and body are the core's (`waft_core::wording`), from
//! the same strings (`src/i18n/notify.en.json`).

use waft_core::Holding;
use waft_core::wording::{file_size, plural, t};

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

/// The label of the button that does something about a send.
pub fn send_action(action: waft_core::SendAction) -> String {
    t(match action {
        waft_core::SendAction::RetryFailed => "notify.retryFailed",
        waft_core::SendAction::Check => "notify.checkDelivery",
        waft_core::SendAction::SendAgain => "notify.sendAgain",
    })
}

/// The label of a declined offer's Undo button.
pub fn undo() -> String {
    t("notify.undo")
}

/// The label of a finished receive's button: phones open what was saved,
/// desktops show it in its folder.
pub fn show_saved() -> String {
    t(if cfg!(mobile) {
        "notify.open"
    } else {
        "notify.showInFolder"
    })
}

/// The label of the button that opens a transfer's History row.
pub fn history_row() -> String {
    t("notify.details")
}

/// The tray's labels: open, quit.
#[cfg_attr(mobile, allow(dead_code))]
pub fn tray_actions() -> (String, String) {
    (t("tray.open"), t("tray.quit"))
}

/// The title of the dialog that says why nothing was sent.
#[cfg(target_os = "macos")]
pub fn cannot_send() -> String {
    t("tray.cannotSend")
}

/// Why the clipboard can't be sent.
#[cfg(target_os = "macos")]
pub fn clipboard_refusal(why: crate::clipboard::Refusal) -> String {
    use crate::clipboard::Refusal;
    t(match why {
        Refusal::Empty => "tray.clipboard.empty",
        Refusal::Secret => "tray.clipboard.secret",
        Refusal::Blocked => "tray.clipboard.blocked",
    })
}

/// The label of the button that stops a send.
pub fn cancel() -> String {
    t("notify.cancel")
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

#[cfg(test)]
mod tests {
    use waft_core::{HeldFor, HeldSend, Holding};

    use super::{conflict_actions, offer_actions, quit_busy_text, tray_actions, tray_status};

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
    fn every_button_is_worded_from_the_ui_strings() {
        assert_eq!(offer_actions(false), ("Accept".into(), "Decline".into()));
        assert_eq!(
            offer_actions(true),
            ("Take it here".into(), "Leave it".into())
        );
        assert_eq!(conflict_actions(), ("Keep both".into(), "Replace".into()));
        assert_eq!(super::undo(), "Undo");
    }
}
