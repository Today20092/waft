//! The tag stays with the alert. The tap follows the newest transfer in it.
//! Both phone shells carry the full action on the notification itself, so
//! even after process death no lookup in an old action table is needed.
use super::{Notification, buttons, notification_text};

#[derive(serde::Serialize)]
pub(crate) struct Notice {
    tag: String,
    remove: bool,
    question: bool,
    ongoing: bool,
    title: String,
    body: String,
    tap: String,
    actions: Vec<Button>,
}

#[derive(serde::Serialize)]
struct Button {
    id: String,
    title: String,
}

pub(super) fn notice(note: &Notification) -> Notice {
    use Notification::*;
    let (tag, tap) = match note {
        PairRequest { id, .. } | PairClosed { id } => {
            (format!("pair:{}", id.0), format!("prompt:pair:{}", id.0))
        }
        MyDeviceRequest { id, .. } | MyDeviceClosed { id } => {
            (format!("device:{}", id.0), "people".into())
        }
        Received { alert, id, .. } | Sent { alert, id, .. } => {
            (format!("transfer:{}", alert.0), format!("details:{}", id.0))
        }
        TransferFailed { id, .. } | SendEnded { id, .. } => {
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
    };
    let (title, body) = notification_text::text(note);
    let actions = buttons(note)
        .into_iter()
        .flat_map(|(_, actions)| actions)
        .map(|action| Button {
            id: action.id().into(),
            title: action.title().into(),
        })
        .collect();
    Notice {
        tag,
        remove: matches!(
            note,
            OfferClosed { .. } | PairClosed { .. } | MyDeviceClosed { .. }
        ),
        question: matches!(
            note,
            IncomingOffer { .. }
                | OfferDeclined { .. }
                | ReceiveConflict { .. }
                | PairRequest { .. }
                | MyDeviceRequest { .. }
        ),
        ongoing: matches!(note, ReceiveConflict { .. }),
        title,
        body,
        tap,
        actions,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notifications::{Tap, tap_of};
    use waft_core::{
        ContactId, ContentKind, ContentSummary, QuestionAnswer, QuestionId, TransferId,
    };

    #[test]
    fn a_batch_replaces_in_place_but_every_tap_names_the_latest_row() {
        let id = |s: &str| TransferId(s.into());
        let content = ContentSummary {
            kind: ContentKind::File,
            count: 2,
            size: 10,
            names: vec![],
        };
        let received = |latest| {
            notice(&Notification::Received {
                alert: id("first"),
                id: latest,
                from: None,
                content: content.clone(),
                saved: true,
                already_here: false,
            })
        };
        let latest = received(id("second"));
        assert_eq!(received(id("first")).tag, latest.tag);
        assert_eq!(tap_of(&latest.tap), Some(Tap::Details(id("second"))));
        assert_eq!(tap_of(&latest.actions[0].id), Some(Tap::Show(id("second"))));
        let sent = notice(&Notification::Sent {
            alert: id("first"),
            id: id("second"),
            content,
            to: None,
        });
        assert_eq!(sent.tap, latest.tap);
        assert!(!sent.question);
    }

    #[test]
    fn a_question_closes_only_its_own_tag_and_keeps_its_identity_on_the_phone() {
        let id = TransferId("one".into());
        let question = QuestionId("q".into());
        let offer = notice(&Notification::IncomingOffer {
            id: id.clone(),
            question: question.clone(),
            from: waft_core::TransferPeer::Stranger { name: None },
            content: ContentSummary {
                kind: ContentKind::File,
                count: 1,
                size: 1,
                names: vec![],
            },
            instead_of: None,
            drop_folder: None,
        });
        assert!(offer.question && !offer.remove);
        assert_eq!(tap_of(&offer.tap), Some(Tap::Prompt("offer:one".into())));
        let json = serde_json::to_value(&offer).unwrap();
        for (i, answer) in [QuestionAnswer::Accept, QuestionAnswer::Decline]
            .into_iter()
            .enumerate()
        {
            assert_eq!(
                tap_of(json["actions"][i]["id"].as_str().unwrap()),
                Some(Tap::Answer(id.clone(), question.clone(), answer))
            );
        }
        let close = notice(&Notification::OfferClosed { id });
        assert!(close.remove);
        assert_eq!(offer.tag, close.tag);
        let device = notice(&Notification::MyDeviceRequest {
            id: ContactId("one".into()),
            name: String::new(),
        });
        assert_ne!(device.tag, close.tag);
        assert_eq!(device.tap, "people");
        assert_eq!(
            device.body,
            "A contact wants to join My devices. Open People to decide."
        );
    }
}
