//! What each recipient of a transfer got: the one place a leg's states, the
//! outcome and the items reported become a result. Send, History and the
//! notifications count and word these (`src/i18n/outcome.ts`,
//! `notify/wording.rs`), so none of them decides success again.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use specta::Type;

use super::{Direction, Recipient, RecipientState, TransferOutcome};
use crate::error::CoreError;
use crate::nearby::is_localsend;

/// How one recipient's delivery stands, named for the strongest evidence
/// there is. In the order a summary lists them.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Type,
)]
#[serde(rename_all = "camelCase")]
pub enum Delivery {
    /// The recipient's device confirmed it saved everything it took.
    Delivered,
    /// Some of the accepted items were saved, and some were not.
    Partial,
    /// Their device has it, verified, but its app doesn't say where it was
    /// saved (LocalSend, Magic Wormhole).
    Received,
    /// A holder says it delivered it; the recipient signed no receipt (#321).
    HolderSays,
    /// Someone downloaded from the link: no word on who, or whether they kept it.
    Served,
    /// Receives: every file was here already, so none was saved again.
    AlreadyHere,
    /// An attempt is under way.
    Pending,
    /// Waiting in the Outbox.
    Queued,
    /// Kept by a holder until the recipient is online.
    Held,
    /// Everything was sent, but the last reply never came: it may have arrived.
    Unconfirmed,
    Declined,
    /// Their device asked, and nobody said yes or no in time (#773).
    NoAnswer,
    Failed,
    Expired,
    /// The holder dropped it before it was delivered.
    Removed,
    Cancelled,
}

impl Delivery {
    /// Their device has it, on whatever word.
    pub(crate) fn arrived(self) -> bool {
        use Delivery::*;
        matches!(
            self,
            Delivered | Received | HolderSays | Served | AlreadyHere
        )
    }

    /// It ended without all of it reaching them: who Send again goes to.
    pub(crate) fn missed(self) -> bool {
        !self.arrived() && !matches!(self, Self::Pending | Self::Queued | Self::Held)
    }
}

/// One recipient's result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct RecipientResult {
    pub delivery: Delivery,
    /// Per item, when the recipient said how each ended and they differ.
    #[serde(default)]
    pub items: Option<ItemTally>,
}

impl RecipientResult {
    pub(crate) fn unconfirmed(&self) -> bool {
        self.delivery == Delivery::Unconfirmed
            || self.items.is_some_and(|items| items.unconfirmed > 0)
    }
}

impl From<Delivery> for RecipientResult {
    fn from(delivery: Delivery) -> Self {
        Self {
            delivery,
            items: None,
        }
    }
}

/// How the items offered to one recipient ended. Counts items, never recipients.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct ItemTally {
    pub total: u32,
    pub delivered: u32,
    /// Left out on purpose when the offer was accepted.
    pub skipped: u32,
    pub failed: u32,
    /// Accepted, with no usable word on how it ended.
    pub unconfirmed: u32,
    /// Stopped by a cancel before it was saved.
    #[serde(default)]
    pub cancelled: u32,
}

/// How one accepted item ended, as its receiver reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ItemEnd {
    /// Its place in the offer.
    pub item: u32,
    pub saved: bool,
}

/// Tallies a receiver's `reports` against the items it `accepted` of the
/// `offered`. Reports come from a peer: an item reported twice or not at all
/// stays unconfirmed, and one it never accepted makes the whole report unusable.
pub(crate) fn tally_items(offered: u32, accepted: &[u32], reports: &[ItemEnd]) -> ItemTally {
    let usable = reports.iter().all(|r| accepted.contains(&r.item));
    let mut ends: HashMap<u32, Option<bool>> = HashMap::new();
    for r in reports.iter().filter(|_| usable) {
        ends.entry(r.item)
            .and_modify(|end| *end = None)
            .or_insert(Some(r.saved));
    }
    let mut tally = ItemTally {
        total: offered,
        skipped: offered.saturating_sub(accepted.len() as u32),
        ..ItemTally::default()
    };
    for item in accepted {
        match ends.get(item).copied().flatten() {
            Some(true) => tally.delivered += 1,
            Some(false) => tally.failed += 1,
            None => tally.unconfirmed += 1,
        }
    }
    tally
}

impl From<ItemTally> for RecipientResult {
    fn from(items: ItemTally) -> Self {
        let delivery = match items {
            ItemTally {
                failed: 0,
                unconfirmed: 0,
                cancelled: 0,
                ..
            } => Delivery::Delivered,
            _ if items.delivered > 0 => Delivery::Partial,
            _ if items.unconfirmed > 0 => Delivery::Unconfirmed,
            _ if items.cancelled > 0 => Delivery::Cancelled,
            _ => Delivery::Failed,
        };
        Self {
            delivery,
            items: (items.delivered < items.total).then_some(items),
        }
    }
}

/// One recipient's result, from its leg's last state and, once the transfer
/// ended, its outcome. A leg that reached no end of its own ended as the
/// transfer did.
pub(crate) fn result(
    direction: Direction,
    recipient: &Recipient,
    state: Option<&RecipientState>,
    outcome: Option<&TransferOutcome>,
) -> RecipientResult {
    let completed = || match (direction, recipient) {
        (Direction::Send, Recipient::Link) => Delivery::Served,
        (Direction::Send, Recipient::Wormhole) => Delivery::Received,
        (Direction::Send, Recipient::Nearby { device_id }) if is_localsend(device_id) => {
            Delivery::Received
        }
        _ => Delivery::Delivered,
    };
    let delivery = match (state, outcome) {
        (Some(RecipientState::Queued { .. }), _) => Delivery::Queued,
        (Some(RecipientState::Declined), _) => Delivery::Declined,
        (Some(RecipientState::Partial { items, .. }), _) => {
            let mut got = RecipientResult::from(*items);
            if got.delivery == Delivery::Delivered {
                got.delivery = completed();
            }
            return got;
        }
        (Some(RecipientState::Failed { error }), _) => match error {
            CoreError::Unconfirmed => Delivery::Unconfirmed,
            CoreError::NoAnswer => Delivery::NoAnswer,
            CoreError::LinkExpired if *recipient == Recipient::Link => Delivery::Expired,
            _ => Delivery::Failed,
        },
        // A link goes on serving after a download, so a later one's state
        // doesn't undo the first.
        (Some(RecipientState::Done), _) | (_, Some(TransferOutcome::Completed)) => completed(),
        (_, None) => Delivery::Pending,
        (_, Some(TransferOutcome::Declined)) => Delivery::Declined,
        (_, Some(TransferOutcome::Cancelled)) => Delivery::Cancelled,
        (_, Some(TransferOutcome::Expired | TransferOutcome::HeldExpired)) => Delivery::Expired,
        (_, Some(TransferOutcome::HeldRemoved)) => Delivery::Removed,
        (
            _,
            Some(TransferOutcome::Failed {
                error: CoreError::NoAnswer,
            }),
        ) => Delivery::NoAnswer,
        (_, Some(TransferOutcome::Failed { .. })) => Delivery::Failed,
    };
    delivery.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contacts::ContactId;
    use crate::outbox::OutboxId;

    fn contact() -> Recipient {
        Recipient::Contact {
            id: ContactId("c".into()),
        }
    }

    fn sent(state: Option<RecipientState>, outcome: Option<TransferOutcome>) -> Delivery {
        result(
            Direction::Send,
            &contact(),
            state.as_ref(),
            outcome.as_ref(),
        )
        .delivery
    }

    #[test]
    fn each_state_and_outcome_has_one_result() {
        use TransferOutcome as O;
        let failed = |error| RecipientState::Failed { error };
        let gone = || CoreError::network("gone");
        let queued = RecipientState::Queued {
            entry: OutboxId("o".into()),
        };
        for (state, outcome, expected) in [
            (None, None, Delivery::Pending),
            (Some(RecipientState::Waiting), None, Delivery::Pending),
            (Some(RecipientState::Transferring), None, Delivery::Pending),
            // The transfer may go on for others: this one's end already stands.
            (Some(RecipientState::Done), None, Delivery::Delivered),
            (Some(RecipientState::Declined), None, Delivery::Declined),
            (
                Some(RecipientState::Done),
                Some(O::Cancelled),
                Delivery::Delivered,
            ),
            (Some(queued), Some(O::Completed), Delivery::Queued),
            (Some(failed(gone())), Some(O::Completed), Delivery::Failed),
            (
                Some(failed(CoreError::Unconfirmed)),
                Some(O::Completed),
                Delivery::Unconfirmed,
            ),
            // No end of its own: cancelled with the rest.
            (
                Some(RecipientState::Transferring),
                Some(O::Cancelled),
                Delivery::Cancelled,
            ),
            // A held send's end has an outcome and no states.
            (None, Some(O::Completed), Delivery::Delivered),
            (None, Some(O::HeldExpired), Delivery::Expired),
            (None, Some(O::HeldRemoved), Delivery::Removed),
            (None, Some(O::Declined), Delivery::Declined),
            (None, Some(O::Failed { error: gone() }), Delivery::Failed),
        ] {
            assert_eq!(
                sent(state.clone(), outcome.clone()),
                expected,
                "{state:?} {outcome:?}"
            );
        }
    }

    #[test]
    fn a_result_claims_no_more_than_its_carrier_proves() {
        let localsend = Recipient::Nearby {
            device_id: "localsend:a".into(),
        };
        let selected = RecipientState::Partial {
            error: CoreError::invalid("they took only some of the files"),
            items: ItemTally {
                total: 2,
                delivered: 1,
                skipped: 1,
                ..Default::default()
            },
        };
        let got = result(Direction::Send, &localsend, Some(&selected), None);
        assert_eq!(got.delivery, Delivery::Received);
        assert_eq!(got.items.unwrap().skipped, 1);
        for (direction, to, expected) in [
            (Direction::Send, contact(), Delivery::Delivered),
            (Direction::Send, Recipient::Link, Delivery::Served),
            (Direction::Send, Recipient::Wormhole, Delivery::Received),
            (Direction::Send, localsend.clone(), Delivery::Received),
            (Direction::Receive, localsend, Delivery::Delivered),
            (Direction::Receive, Recipient::Link, Delivery::Delivered),
        ] {
            let done = Some(&RecipientState::Done);
            assert_eq!(
                result(direction, &to, done, None).delivery,
                expected,
                "{to:?}"
            );
        }
        // A second download under way when the user stops the link.
        let again = result(
            Direction::Send,
            &Recipient::Link,
            Some(&RecipientState::Transferring),
            Some(&TransferOutcome::Completed),
        );
        assert_eq!(again.delivery, Delivery::Served);
        let expired = RecipientState::Failed {
            error: CoreError::LinkExpired,
        };
        let expired = result(Direction::Send, &Recipient::Link, Some(&expired), None);
        assert_eq!(expired.delivery, Delivery::Expired);
    }

    fn ends(saved: std::ops::Range<u32>, failed: &[u32]) -> Vec<ItemEnd> {
        let failed = failed.iter().map(|&item| ItemEnd { item, saved: false });
        saved
            .map(|item| ItemEnd { item, saved: true })
            .chain(failed)
            .collect()
    }

    #[test]
    fn ten_offered_eight_accepted_seven_saved_one_failed() {
        let accepted: Vec<u32> = (0..8).collect();
        let tally = tally_items(10, &accepted, &ends(0..7, &[7]));
        assert_eq!(
            tally,
            ItemTally {
                total: 10,
                delivered: 7,
                skipped: 2,
                failed: 1,
                unconfirmed: 0,
                cancelled: 0,
            }
        );
        assert_eq!(RecipientResult::from(tally).delivery, Delivery::Partial);
    }

    #[test]
    fn a_report_that_doesnt_add_up_is_never_full_success() {
        let accepted = [0, 1, 2];
        let delivery = |reports: &[ItemEnd]| {
            let tally = tally_items(3, &accepted, reports);
            (RecipientResult::from(tally).delivery, tally.unconfirmed)
        };
        assert_eq!(delivery(&ends(0..3, &[])), (Delivery::Delivered, 0));
        assert_eq!(
            delivery(&ends(0..2, &[])),
            (Delivery::Partial, 1),
            "missing"
        );
        assert_eq!(
            delivery(&ends(0..3, &[2])),
            (Delivery::Partial, 1),
            "twice, saved and failed"
        );
        assert_eq!(
            delivery(&ends(0..4, &[])),
            (Delivery::Unconfirmed, 3),
            "unknown"
        );
        assert_eq!(delivery(&[]), (Delivery::Unconfirmed, 3));
        assert_eq!(delivery(&ends(0..0, &[0, 1, 2])), (Delivery::Failed, 0));
        // Everything it took arrived; the rest was left out on purpose.
        let skipped = RecipientResult::from(tally_items(10, &accepted, &ends(0..3, &[])));
        assert_eq!(skipped.delivery, Delivery::Delivered);
        assert_eq!(skipped.items.map(|i| i.skipped), Some(7));
    }
}
