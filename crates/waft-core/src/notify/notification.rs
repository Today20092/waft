//! What the core asks a host to show.

use serde::{Deserialize, Serialize};
use specta::Type;

use super::{ContentSummary, TransferPeer};
use crate::contacts::ContactId;
use crate::error::CoreError;
use crate::pairing::PairRequestId;
use crate::transfer::{QuestionId, RecipientResult, TransferId};

/// A notification the core asks the platform to show: a message key and its
/// parameters. `notify/wording` words it with the UI's strings (`notify.*`), for every host.
/// With `Settings::notify_private` every name in it is empty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "key", rename_all = "camelCase")]
pub enum Notification {
    /// A stricter privacy setting withdraws queued and visible notices.
    Clear,
    /// `id` and `question` let the notification answer it (`Core::answer_question`).
    IncomingOffer {
        id: TransferId,
        question: QuestionId,
        from: TransferPeer,
        content: ContentSummary,
        /// A held send for another of my devices, by name: "Take it here instead?".
        #[serde(rename = "insteadOf")]
        instead_of: Option<String>,
        /// The sender's Drop folder it comes from: accepting lets its later
        /// sends arrive unasked, so the notification sends the user to the app.
        #[serde(rename = "dropFolder")]
        drop_folder: Option<String>,
    },
    /// `id`'s offer was declined; its notification offers Undo
    /// (`Core::answer_question`) until the sender is told.
    OfferDeclined {
        id: TransferId,
        question: QuestionId,
    },
    /// `id`'s notification has nothing left to do: if still shown, it goes.
    OfferClosed {
        id: TransferId,
    },
    /// `id`'s receive waits on keep both or replace (`Core::answer_question`)
    /// for `names`. `from` is the sender as its offer named it, `None`
    /// when unknown. `OfferClosed` takes it away once answered.
    ReceiveConflict {
        id: TransferId,
        question: QuestionId,
        from: Option<TransferPeer>,
        content: ContentSummary,
        names: Vec<String>,
    },
    /// `PairClosed` takes it away.
    PairRequest {
        id: PairRequestId,
        name: String,
    },
    /// `id`'s pair request was answered, expired or withdrawn: its notification goes.
    PairClosed {
        id: PairRequestId,
    },
    /// An existing contact wants to join My devices. Answer only in People.
    MyDeviceRequest {
        id: ContactId,
        name: String,
    },
    MyDeviceClosed {
        id: ContactId,
    },
    /// `from` is `None` for a link or code, which doesn't say who shared it.
    /// Several from one contact or device share a notification: `alert` is the
    /// first one's id, which its notification keeps; `content` sums them up.
    Received {
        id: TransferId,
        alert: TransferId,
        /// It was saved where the shell can show it (its History row's `saved_to`).
        saved: bool,
        from: Option<TransferPeer>,
        content: ContentSummary,
        /// Every file was already here, byte for byte, so none was saved again.
        #[serde(rename = "alreadyHere")]
        already_here: bool,
    },
    /// A send started away from Waft's screens (`Core::send_announced`), which
    /// its notification can cancel. Its end replaces it, or `OfferClosed`.
    Sending {
        /// The transfer's id, or its Outbox entry's when `queued`.
        id: TransferId,
        to: Option<TransferPeer>,
        content: ContentSummary,
        /// The contact is offline: it goes once they are online.
        queued: bool,
        /// Another program asked for it, not the user in Waft.
        #[serde(rename = "byApp")]
        by_app: bool,
    },
    /// `to` is `None` for a link or code, and for a send to several. Every
    /// recipient's device confirmed it saved it all. `alert` as in `Received`.
    Sent {
        id: TransferId,
        alert: TransferId,
        to: Option<TransferPeer>,
        content: ContentSummary,
    },
    /// A send ended in any other way than all delivered or all failed;
    /// `results` says how it stands with each recipient. `to` as in `Sent`.
    SendEnded {
        id: TransferId,
        to: Option<TransferPeer>,
        content: ContentSummary,
        results: Vec<RecipientResult>,
        /// What the notification can do about it (`Core::act_on_send`).
        action: Option<SendAction>,
    },
    TransferFailed {
        id: TransferId,
        /// `None` under private wording: a reason can name a file.
        error: Option<CoreError>,
        /// The other side, `None` as in `Received` and `Sent`.
        peer: Option<TransferPeer>,
        /// A send can fail even when History offers no further action.
        sending: bool,
        action: Option<SendAction>,
    },
}

/// What one tap does about a send that ended badly for someone, without a
/// word about second copies or a choice between people.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum SendAction {
    /// `Core::retry_failed`, for everyone it goes to.
    RetryFailed,
    /// `Core::check_delivery`, for everyone it may have reached.
    Check,
    /// `Core::resend`, to the only one it was for.
    SendAgain,
}
