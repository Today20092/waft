//! Words a core [`Notification`] for the desktop and Android shells, with the
//! same strings the UI uses (`src/i18n`).

use std::collections::BTreeMap;
use std::sync::OnceLock;

use serde_json::Value;
use waft_core::{
    ContentKind, ContentSummary, CoreError, Delivery, Direction, Holding, Notification,
    RecipientResult, RunningSummary, TransferPeer,
};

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

/// The title of the notification shown while transfers run. Its body is
/// [`progress_body`].
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub fn progress_title(running: &RunningSummary) -> String {
    let sending = match running.direction {
        None => return t("notify.sendingAndReceiving"),
        Some(direction) => direction == Direction::Send,
    };
    match (&running.content, &running.peer) {
        (None, _) if sending => t("notify.sending"),
        (None, _) => t("notify.receiving"),
        (Some(content), None) => {
            let key = if sending {
                "notify.sendingWhat"
            } else {
                "notify.receivingWhat"
            };
            t(key).replace("{what}", &what("aKind", content))
        }
        (Some(content), Some(peer)) => {
            let key = if sending {
                "notify.sendingWhatTo"
            } else {
                "notify.receivingWhatFrom"
            };
            what_who(&t(key), &what("aKind", content), &who(peer, "inside"))
        }
    }
}

/// The tray's labels: open, quit.
#[cfg_attr(mobile, allow(dead_code))]
pub fn tray_actions() -> (String, String) {
    (t("tray.open"), t("tray.quit"))
}

/// What the Mac's menu calls each contact and the two ways to send to it.
#[cfg(target_os = "macos")]
pub fn tray_contact(name: &str, online: bool) -> String {
    if online {
        name.to_owned()
    } else {
        t("tray.offline").replace("{name}", name)
    }
}

/// "Send files…" and "Send clipboard".
#[cfg(target_os = "macos")]
pub fn tray_sends() -> (String, String) {
    (t("tray.sendFiles"), t("tray.sendClipboard"))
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

/// "a photo" or "3 photos"; `form` is `kind` where it opens a sentence ("Photo").
fn what(form: &str, content: &ContentSummary) -> String {
    let kind = match content.kind {
        ContentKind::Photo => "photo",
        ContentKind::Video => "video",
        ContentKind::Audio => "audio",
        ContentKind::Document => "document",
        ContentKind::Folder => "folder",
        ContentKind::Archive => "archive",
        ContentKind::Text => "text",
        ContentKind::Link => "link",
        ContentKind::File => "file",
        ContentKind::Mixed => "mixed",
    };
    plural(&format!("notify.{form}.{kind}"), content.count as usize)
}

/// The other side, at the `start` of a sentence or `inside` it. A stranger's
/// own name is never here, only in [`label`], so it can't pass for a contact's.
/// An empty name is private wording's: it says only how well they are known.
fn who(peer: &TransferPeer, place: &str) -> String {
    match peer {
        TransferPeer::MyDevice { name } if name.is_empty() => {
            t(&format!("notify.private.myDevice.{place}"))
        }
        TransferPeer::Contact { name } if name.is_empty() => {
            t(&format!("notify.private.contact.{place}"))
        }
        TransferPeer::MyDevice { name } | TransferPeer::Contact { name } => name.clone(),
        TransferPeer::Stranger { name: Some(_) } => t(&format!("notify.stranger.{place}")),
        TransferPeer::Stranger { name: None } => t(&format!("notify.nearby.{place}")),
    }
}

/// "Pixel 8 (not in your contacts)", for a stranger that gave a name.
fn label(peer: Option<&TransferPeer>) -> Option<String> {
    match peer {
        Some(TransferPeer::Stranger { name: Some(name) }) if !name.is_empty() => {
            Some(t("notify.strangerName").replace("{name}", name))
        }
        _ => None,
    }
}

/// Fills a message's `{what}`, which is always Waft's own words, then its
/// `{who}`, so a peer's name is never read as a placeholder.
fn what_who(message: &str, what: &str, who: &str) -> String {
    message.replace("{what}", what).replace("{who}", who)
}

/// `name`, or the words `key` has for it under private wording.
fn named(name: &str, key: &str) -> String {
    if name.is_empty() {
        t(key)
    } else {
        name.to_owned()
    }
}

/// "a.jpg, b.jpg and 2 more".
fn listed(names: &[String], count: usize) -> String {
    let listed = names.join(", ");
    match count.saturating_sub(names.len()) {
        0 => listed,
        more => format!("{listed} {}", plural("receiver.conflictsMore", more)),
    }
}

/// The parts that say something, with a dot between.
fn joined(parts: impl IntoIterator<Item = Option<String>>) -> String {
    let parts: Vec<_> = parts.into_iter().flatten().collect();
    parts.join(" · ")
}

/// "Pixel 8 (not in your contacts) · IMG_2041.jpg · 3.2 MB".
fn details(peer: Option<&TransferPeer>, content: &ContentSummary) -> String {
    let names = (!content.names.is_empty()).then(|| listed(&content.names, content.count as usize));
    joined([label(peer), names, Some(file_size(content.size))])
}

/// How a send stands, the headline first: `["2 of 3 delivered", "1 declined"]`.
/// `outcomeParts` in `src/i18n/outcome.ts` does the same; `outcomes.cases.json`
/// tests both.
fn outcome_parts(results: &[RecipientResult]) -> Vec<String> {
    let name = |d: Delivery| serde_json::to_value(d).unwrap_or_default();
    let word = |d| t(&format!("outcome.{}", name(d).as_str().unwrap_or_default()));
    let part = |key: &str, count: usize| {
        t(&format!("outcome.count.{key}")).replace("{count}", &count.to_string())
    };
    let part_of = |count: usize, total: usize| {
        part("delivered", count).replace("{total}", &total.to_string())
    };
    if let [only] = results
        && let Some(items) = only.items
    {
        let rest = [
            ("skipped", items.skipped),
            ("failed", items.failed),
            ("unconfirmed", items.unconfirmed),
            ("cancelled", items.cancelled),
        ];
        let rest = rest.iter().filter(|(_, count)| *count > 0);
        return std::iter::once(part_of(items.delivered as usize, items.total as usize))
            .chain(rest.map(|(key, count)| part(key, *count as usize)))
            .collect();
    }
    let mut counts: BTreeMap<Delivery, usize> = BTreeMap::new();
    for r in results {
        *counts.entry(r.delivery).or_default() += 1;
    }
    if counts.contains_key(&Delivery::Pending) {
        return vec![word(Delivery::Pending)];
    }
    if counts.len() == 1 {
        let all = results[0].delivery;
        return vec![match all {
            Delivery::Delivered => t("outcome.sent"),
            _ => word(all),
        }];
    }
    let delivered = counts.remove(&Delivery::Delivered).unwrap_or_default();
    std::iter::once(part_of(delivered, results.len()))
        .chain(
            (counts.iter()).map(|(d, count)| part(name(*d).as_str().unwrap_or_default(), *count)),
        )
        .collect()
}

/// The same sentence as the app's toasts (`describeError`).
pub fn error_text(error: &CoreError) -> String {
    let none = (None, "");
    let (key, (var, value)) = match error {
        CoreError::NotFound { what } => ("notFound", (Some("{what}"), what.as_str())),
        CoreError::InvalidInput { reason } => ("invalidInput", (Some("{reason}"), reason.as_str())),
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
        CoreError::FilesChanged => ("filesChanged", none),
        CoreError::LinkExpired => ("linkExpired", none),
        CoreError::Unconfirmed => ("unconfirmed", none),
        CoreError::Cancelled => ("cancelled", none),
    };
    let body = t(&format!("error.{key}"));
    let body = match var {
        Some(var) => body.replace(var, value),
        None => body,
    };
    capitalize(&body)
}

/// The title and body to show. File names and a stranger's name are only ever
/// in the body: a locked Android screen shows the title alone.
pub fn text(note: &Notification) -> (String, String) {
    match note {
        Notification::IncomingOffer {
            from,
            content,
            instead_of,
            drop_folder,
            ..
        } => match (instead_of, drop_folder) {
            (Some(device), _) => {
                let sent = what_who(
                    &t("notify.whatFrom"),
                    &what("kind", content),
                    &who(from, "inside"),
                );
                (
                    t("incomingRequest.insteadOf")
                        .replace("{device}", &named(device, "notify.private.otherDevice")),
                    joined([Some(sent), Some(details(Some(from), content))]),
                )
            }
            // Accepting lets the folder's later sends in unasked, so it says so.
            (None, Some(folder)) => {
                let body = t("notify.dropFolder.body")
                    .replace("{what}", &what("kind", content))
                    .replace("{folder}", &named(folder, "notify.private.folder"));
                (
                    t("notify.dropFolder.title").replace("{who}", &who(from, "start")),
                    joined([label(Some(from)), Some(body)]),
                )
            }
            (None, None) => (
                what_who(
                    &t("notify.incomingOffer.title"),
                    &what("aKind", content),
                    &who(from, "start"),
                ),
                details(Some(from), content),
            ),
        },
        Notification::OfferDeclined { .. } => (
            t("notify.offerDeclined.title"),
            t("notify.offerDeclined.body"),
        ),
        // Never shown: they take a notification away.
        Notification::Clear
        | Notification::OfferClosed { .. }
        | Notification::MyDeviceClosed { .. }
        | Notification::PairClosed { .. } => (String::new(), String::new()),
        Notification::ReceiveConflict {
            from,
            content,
            names,
            ..
        } => {
            let what = what("aKind", content);
            let title = match from {
                Some(from) => what_who(
                    &plural("notify.conflict.title", names.len()),
                    &what,
                    &who(from, "start"),
                ),
                None => {
                    plural("notify.conflict.titleUnknown", names.len()).replace("{what}", &what)
                }
            };
            // The first two; the receive screen shows the rest.
            let listed = listed(&names[..names.len().min(2)], names.len());
            let body = if names.iter().all(String::is_empty) {
                t("notify.private.conflict")
            } else {
                t("notify.conflict.body").replace("{names}", &listed)
            };
            (title, joined([label(from.as_ref()), Some(body)]))
        }
        Notification::MyDeviceRequest { name, .. } => (
            t("notify.myDevice.title"),
            if name.is_empty() {
                t("notify.private.myDeviceRequest")
            } else {
                t("notify.myDevice.body").replace("{name}", name)
            },
        ),
        Notification::PairRequest { name, .. } => (
            t("notify.pairRequest.title"),
            if name.is_empty() {
                t("notify.private.pairRequest")
            } else {
                t("notify.pairRequest.body").replace("{name}", name)
            },
        ),
        Notification::Received {
            from,
            content,
            already_here,
            ..
        } => {
            let title = match (already_here, from) {
                (false, Some(from)) => what_who(
                    &t("notify.received.titleFrom"),
                    &what("kind", content),
                    &who(from, "inside"),
                ),
                (false, None) => {
                    t("notify.received.title").replace("{what}", &what("kind", content))
                }
                (true, from) => {
                    let what = what("aKind", content);
                    let message = t("notify.alreadyHere");
                    match from {
                        Some(from) => what_who(
                            &message.replace("{what}", &t("notify.whatFrom")),
                            &what,
                            &who(from, "inside"),
                        ),
                        None => message.replace("{what}", &what),
                    }
                }
            };
            (title, details(from.as_ref(), content))
        }
        Notification::Sending {
            to,
            content,
            queued,
            by_app,
            ..
        } => {
            let what = what("aKind", content);
            let title = match to {
                Some(to) => what_who(&t("notify.sendingWhatTo"), &what, &who(to, "inside")),
                None => t("notify.sendingWhat").replace("{what}", &what),
            };
            let queued = queued.then(|| t("notify.queued"));
            (
                title,
                joined([
                    by_app.then(|| t("notify.byApp")),
                    queued,
                    Some(details(to.as_ref(), content)),
                ]),
            )
        }
        Notification::Sent { to, content, .. } => {
            let what = what("kind", content);
            let title = match to {
                Some(to) => what_who(&t("notify.sent.titleTo"), &what, &who(to, "inside")),
                None => t("notify.sent.title").replace("{what}", &what),
            };
            (title, details(to.as_ref(), content))
        }
        Notification::SendEnded {
            to,
            content,
            results,
            ..
        } => {
            let mut parts = outcome_parts(results);
            let rest = parts.split_off(1.min(parts.len()));
            let what = what("kind", content);
            let sent = match to {
                Some(to) => what_who(&t("notify.whatTo"), &what, &who(to, "inside")),
                None => what,
            };
            let rest = rest.into_iter().map(Some);
            let body = rest.chain([Some(sent), label(to.as_ref())]);
            (parts.concat(), joined(body))
        }
        Notification::TransferFailed {
            error,
            peer,
            sending,
            ..
        } => {
            let title = match peer {
                Some(peer) => t(if *sending {
                    "notify.transferFailed.to"
                } else {
                    "notify.transferFailed.from"
                })
                .replace("{who}", &who(peer, "inside")),
                None if *sending => t("outcome.failed"),
                None => t("notify.transferFailed.title"),
            };
            let Some(error) = error else {
                return (title, t("notify.private.failed"));
            };
            (
                title,
                joined([label(peer.as_ref()), Some(error_text(error))]),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use waft_core::{
        ContentKind, ContentSummary, CoreError, Delivery, Direction, HeldFor, HeldSend, Holding,
        Notification, PairRequestId, QuestionId, RunningSummary, TransferId, TransferPeer,
    };

    use super::{
        conflict_actions, offer_actions, progress_title, quit_busy_text, text, tray_actions,
        tray_status, what,
    };

    /// The same cases as `src/i18n/outcome.test.ts`.
    #[test]
    fn a_sends_end_is_worded_as_the_app_words_it() {
        #[derive(serde::Deserialize)]
        struct Case {
            results: Vec<waft_core::RecipientResult>,
            parts: Vec<String>,
        }
        let cases = include_str!("../../src/i18n/outcomes.cases.json");
        let cases: Vec<Case> = serde_json::from_str(cases).unwrap();
        for case in cases {
            assert_eq!(super::outcome_parts(&case.results), case.parts);
        }
        let sara = || TransferPeer::Contact {
            name: "Sara".into(),
        };
        let ended = |to, results| Notification::SendEnded {
            id: TransferId("t".into()),
            to,
            content: ContentSummary {
                kind: ContentKind::Video,
                count: 3,
                size: 1,
                names: vec![],
            },
            results,
            action: None,
        };
        let declined = || Delivery::Declined.into();
        assert_eq!(
            text(&ended(Some(sara()), vec![declined()])),
            ("Declined".into(), "3 videos to Sara".into())
        );
        assert_eq!(
            text(&ended(None, vec![declined(), Delivery::Delivered.into()])),
            ("1 of 2 delivered".into(), "1 declined · 3 videos".into())
        );
        let failed = Notification::TransferFailed {
            id: TransferId("t".into()),
            error: Some(CoreError::FilesGone),
            peer: None,
            sending: true,
            action: Some(waft_core::SendAction::SendAgain),
        };
        assert_eq!(text(&failed).0, "Couldn't send");
    }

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

    /// The same cases as `src/i18n/notification.test.ts`: private wording,
    /// where the core left every name empty.
    #[test]
    fn private_wording_names_nobody() {
        let cases = include_str!("../../src/i18n/notify.private.cases.json");
        let cases: Vec<(Notification, String, String)> = serde_json::from_str(cases).unwrap();
        for (note, title, body) in cases {
            assert_eq!(text(&note), (title, body), "{note:?}");
        }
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
        assert_eq!(super::progress_body(0, 1536), "0 B of 1.5 KB");
        assert_eq!(
            super::progress_body(61_865_984, 300_000_000),
            "59 MB of 286 MB"
        );
        let failed = |error| Notification::TransferFailed {
            id: TransferId("t".into()),
            error: Some(error),
            peer: None,
            sending: false,
            action: None,
        };
        let reason = || "why".to_owned();
        for (note, title, body) in [
            (
                Notification::OfferDeclined {
                    id: TransferId("t".into()),
                    question: QuestionId::default(),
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

    fn content(kind: ContentKind, count: u32, size: u64, names: &[&str]) -> ContentSummary {
        ContentSummary {
            kind,
            count,
            size,
            names: names.iter().map(|n| (*n).to_owned()).collect(),
        }
    }

    fn photo() -> ContentSummary {
        content(ContentKind::Photo, 1, 3_355_443, &["IMG_2041.jpg"])
    }

    fn videos() -> ContentSummary {
        content(ContentKind::Video, 3, 1_288_490_189, &["a.mp4", "b.mp4"])
    }

    fn mixed() -> ContentSummary {
        content(ContentKind::Mixed, 3, 12_582_912, &[])
    }

    fn laptop() -> TransferPeer {
        TransferPeer::MyDevice {
            name: "Laptop".into(),
        }
    }

    fn sara() -> TransferPeer {
        TransferPeer::Contact {
            name: "Sara".into(),
        }
    }

    /// A stranger; its name is text, never a template.
    fn stranger(name: Option<&str>) -> TransferPeer {
        TransferPeer::Stranger {
            name: name.map(Into::into),
        }
    }

    fn check<const N: usize>(cases: [(Notification, &str, &str); N]) {
        for (note, title, body) in cases {
            assert_eq!(text(&note), (title.to_owned(), body.to_owned()), "{note:?}");
        }
    }

    #[test]
    fn every_kind_has_its_singular_and_plural() {
        for (kind, one, a, two) in [
            (ContentKind::Photo, "Photo", "a photo", "2 photos"),
            (ContentKind::Video, "Video", "a video", "2 videos"),
            (
                ContentKind::Audio,
                "Audio file",
                "an audio file",
                "2 audio files",
            ),
            (
                ContentKind::Document,
                "Document",
                "a document",
                "2 documents",
            ),
            (ContentKind::Folder, "Folder", "a folder", "2 folders"),
            (
                ContentKind::Archive,
                "Zip file",
                "a zip file",
                "2 zip files",
            ),
            (ContentKind::Text, "Text", "a text", "2 texts"),
            (ContentKind::Link, "Link", "a link", "2 links"),
            (ContentKind::File, "File", "a file", "2 files"),
            (ContentKind::Mixed, "Item", "an item", "2 items"),
        ] {
            let of = |count| content(kind, count, 0, &[]);
            assert_eq!(what("kind", &of(1)), one);
            assert_eq!(what("aKind", &of(1)), a);
            assert_eq!(what("kind", &of(2)), two);
            assert_eq!(what("aKind", &of(2)), two);
        }
    }

    #[test]
    fn offers_say_who_and_what() {
        let offer = |from, content, instead_of: Option<&str>, folder: Option<&str>| {
            Notification::IncomingOffer {
                id: TransferId("t".into()),
                question: QuestionId::default(),
                from,
                content,
                instead_of: instead_of.map(Into::into),
                drop_folder: folder.map(Into::into),
            }
        };
        check([
            (
                offer(laptop(), mixed(), None, None),
                "Laptop wants to send you 3 items",
                "12 MB",
            ),
            (
                offer(sara(), photo(), None, None),
                "Sara wants to send you a photo",
                "IMG_2041.jpg · 3.2 MB",
            ),
            (
                offer(stranger(Some("{what} 8")), videos(), None, None),
                "Someone not in your contacts wants to send you 3 videos",
                "{what} 8 (not in your contacts) · a.mp4, b.mp4 and 1 more · 1.2 GB",
            ),
            (
                offer(stranger(None), photo(), None, None),
                "Someone nearby wants to send you a photo",
                "IMG_2041.jpg · 3.2 MB",
            ),
            (
                offer(sara(), photo(), Some("{who}'s phone"), None),
                "A send for {who}'s phone is waiting. Take it here instead?",
                "Photo from Sara · IMG_2041.jpg · 3.2 MB",
            ),
            (
                offer(stranger(Some("Pixel 8")), videos(), None, Some("{what}")),
                "Someone not in your contacts wants to keep sending you files",
                "Pixel 8 (not in your contacts) · 3 videos from {what}. Open Waft to choose: accepting lets its later files arrive without asking.",
            ),
        ]);
    }

    #[test]
    fn received_and_sent_say_who_and_what() {
        let t = || TransferId("t".into());
        let received = |from, content, already_here| Notification::Received {
            id: t(),
            alert: t(),
            saved: true,
            from,
            content,
            already_here,
        };
        let sent = |to, content| Notification::Sent {
            id: t(),
            alert: t(),
            to,
            content,
        };
        check([
            (
                received(Some(laptop()), photo(), false),
                "Photo received from Laptop",
                "IMG_2041.jpg · 3.2 MB",
            ),
            (
                received(Some(sara()), videos(), false),
                "3 videos received from Sara",
                "a.mp4, b.mp4 and 1 more · 1.2 GB",
            ),
            (
                received(Some(stranger(Some("Pixel 8"))), mixed(), false),
                "3 items received from someone not in your contacts",
                "Pixel 8 (not in your contacts) · 12 MB",
            ),
            (
                received(Some(stranger(None)), mixed(), false),
                "3 items received from someone nearby",
                "12 MB",
            ),
            (
                received(None, photo(), false),
                "Photo received",
                "IMG_2041.jpg · 3.2 MB",
            ),
            (
                received(Some(laptop()), photo(), true),
                "Already on this device: a photo from Laptop",
                "IMG_2041.jpg · 3.2 MB",
            ),
            (
                received(None, videos(), true),
                "Already on this device: 3 videos",
                "a.mp4, b.mp4 and 1 more · 1.2 GB",
            ),
            (
                sent(Some(sara()), videos()),
                "3 videos sent to Sara",
                "a.mp4, b.mp4 and 1 more · 1.2 GB",
            ),
            (
                sent(Some(stranger(Some("Pixel 8"))), mixed()),
                "3 items sent to someone not in your contacts",
                "Pixel 8 (not in your contacts) · 12 MB",
            ),
            (sent(None, mixed()), "3 items sent", "12 MB"),
        ]);
    }

    #[test]
    fn conflicts_and_failures_say_who() {
        let conflict = |from, content, names: &[&str]| Notification::ReceiveConflict {
            id: TransferId("t".into()),
            question: QuestionId::default(),
            from,
            content,
            names: names.iter().map(|n| (*n).to_owned()).collect(),
        };
        let failed = |peer, sending| Notification::TransferFailed {
            id: TransferId("t".into()),
            error: Some(CoreError::Busy),
            peer,
            sending,
            action: None,
        };
        let busy = "That device is busy with another transfer. Try again soon.";
        check([
            (
                conflict(Some(sara()), videos(), &["a", "b", "c", "d"]),
                "Sara is sending you 3 videos, and some names are already taken",
                "a, b and 2 more. The receive waits until you choose.",
            ),
            (
                conflict(Some(stranger(Some("Pixel 8"))), photo(), &["a"]),
                "Someone not in your contacts is sending you a photo, and that name is already taken",
                "Pixel 8 (not in your contacts) · a. The receive waits until you choose.",
            ),
            (
                conflict(None, photo(), &["{names}.txt"]),
                "You're receiving a photo, and that name is already taken",
                "{names}.txt. The receive waits until you choose.",
            ),
            (failed(Some(sara()), true), "Transfer to Sara failed", busy),
            (
                failed(Some(laptop()), false),
                "Transfer from Laptop failed",
                busy,
            ),
            (
                failed(Some(stranger(Some("Pixel 8"))), false),
                "Transfer from someone not in your contacts failed",
                &format!("Pixel 8 (not in your contacts) · {busy}"),
            ),
        ]);
    }

    #[test]
    fn progress_says_who_and_what() {
        let title = |direction, content, peer| {
            progress_title(&RunningSummary {
                direction,
                peer,
                content,
                done: 0,
                total: 0,
            })
        };
        let (send, receive) = (Some(Direction::Send), Some(Direction::Receive));
        for (title, expected) in [
            (
                title(send, Some(photo()), Some(sara())),
                "Sending a photo to Sara",
            ),
            (
                title(receive, Some(videos()), Some(laptop())),
                "Receiving 3 videos from Laptop",
            ),
            (
                title(receive, Some(mixed()), Some(stranger(Some("Pixel 8")))),
                "Receiving 3 items from someone not in your contacts",
            ),
            (title(send, Some(mixed()), None), "Sending 3 items"),
            (title(receive, Some(photo()), None), "Receiving a photo"),
            (title(send, None, None), "Sending"),
            (title(receive, None, None), "Receiving"),
            (title(None, None, None), "Sending and receiving"),
        ] {
            assert_eq!(title, expected);
        }
    }
}
