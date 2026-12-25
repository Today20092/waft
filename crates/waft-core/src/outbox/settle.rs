//! How a held send's end settles its Outbox entry (ADR 0013, #321): pure, so
//! each case is a unit test instead of three Cores racing over loopback.

use super::{OutboxEntry, OutboxId, OutboxState, PendingCancel};
use crate::error::CoreError;
use crate::held::{HeldOutcome, Receipt};
use crate::transfer::TransferOutcome;

/// Why a send whose last held copy ended undelivered waits here again.
pub(crate) const EXPIRED: &str = "The held copy expired, so it waits here again";
pub(crate) const HOLDER_LOST: &str = "The holder no longer has it, so it waits here again";

/// A holder's word (or the recipient's own receipt) that a held send ended.
pub(crate) struct Word<'a> {
    pub holder: &'a str,
    pub root: &'a str,
    pub for_device: &'a str,
    pub outcome: HeldOutcome,
    pub receipt: Option<&'a Receipt>,
}

/// What this device knows when the word arrives.
pub(crate) struct Known<'a> {
    pub entries: &'a [OutboxEntry],
    /// The devices that may sign for the recipient: its own id, then its
    /// others that may collect it (decision 8). Empty: not a contact.
    pub recipient: &'a [String],
    /// The recipient signs receipts.
    pub recipient_signs: bool,
    /// The holder is older (v0.10.0) and asks for no receipt (#443).
    pub older_holder: bool,
    /// The cancel this device sent that holder for this send, now taken.
    pub cancel: Option<PendingCancel>,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Settle {
    /// Not yet: no entry holds it, but a hand-off for the device may not have
    /// recorded its holder (a lost "Done", or the word beat it). Told again.
    Later,
    /// A cancel from here crossed the end: `delivered` names the cancelled
    /// entry whose History row now says delivered.
    Cancelled {
        delivered: Option<OutboxId>,
        unverified: bool,
    },
    /// The recipient's receipt for a copy that had ended unproven: this entry,
    /// queued or held again since, has arrived.
    Arrived(OutboxId),
    /// `holder`'s copy ended: the entry it keeps closes, or waits here again
    /// with `requeue`'s note, or only leaves that holder.
    Close {
        holder: String,
        last: bool,
        requeue: Option<&'static str>,
        outcome: TransferOutcome,
        unverified: bool,
    },
}

/// What a held send's end does here. `.0`: the recipient's signed receipt
/// proves delivery, so History may call the send verified.
pub(crate) fn decide(word: &Word, known: Known) -> (bool, Settle) {
    let Word {
        holder,
        root,
        for_device,
        ..
    } = *word;
    let entries = known.entries;
    let holds = |e: &OutboxEntry, by: &str| {
        matches!(&e.state, OutboxState::Held { holder: h, root: r, copies, .. }
            if r == root && (h.0 == by || copies.iter().any(|c| c.holder.0 == by)))
    };
    // Only the recipient's signed receipt proves delivery (#321): signed by one
    // of its devices, never by a device holding a copy, which only passes one on.
    let proven = word.receipt.is_some_and(|r| {
        let by = r.by.to_string();
        known.recipient.contains(&by)
            && !entries.iter().any(|e| holds(e, &by))
            && known
                .recipient
                .first()
                .is_some_and(|to| r.checks_out(root, to))
    });
    // An older recipient signs none, and an older holder asks for none, so
    // their word stands, marked as such (#443); otherwise a holder's word
    // alone only says its copy is gone.
    let mut unverified = false;
    let outcome = match word.outcome {
        HeldOutcome::Delivered if proven => HeldOutcome::Delivered,
        HeldOutcome::Delivered if !known.older_holder && known.recipient_signs => {
            HeldOutcome::Removed
        }
        HeldOutcome::Delivered => {
            unverified = true;
            HeldOutcome::Delivered
        }
        other => other,
    };
    let verify = proven && word.outcome == HeldOutcome::Delivered;
    // Cancelled here: it ended at the holder before the cancel arrived.
    if let Some(cancel) = known.cancel {
        let delivered = cancel.entry.filter(|_| outcome == HeldOutcome::Delivered);
        let settle = Settle::Cancelled {
            delivered,
            unverified,
        };
        return (verify, settle);
    }
    // Straight from the recipient: it settles the entry whichever holder
    // keeps it, and is never told again.
    let direct = proven && word.receipt.is_some_and(|r| r.by.to_string() == holder);
    let ours = || entries.iter().filter(|e| e.contact.0 == for_device);
    let held = ours().any(|e| matches!(&e.state, OutboxState::Held { root: r, .. } if r == root));
    // A copy another holder made that this device hasn't heard of yet
    // (#322): told again once that holder says, so its end isn't lost.
    if held && !ours().any(|e| holds(e, holder)) && !direct {
        return (verify, Settle::Later);
    }
    // A hand-off still running may be the one that holds it: copying, or
    // queued or delivering again after a lost "Done". Settled once it says,
    // also on the recipient's receipt, which would otherwise find no entry
    // and be lost (#496).
    // shortcut: an end for a cancelled send is told again while another send
    // to the same device waits; harmless, it settles nothing.
    let handing_over = ours().any(|e| {
        matches!(
            e.state,
            OutboxState::Queued | OutboxState::Delivering { .. } | OutboxState::Copying { .. }
        )
    });
    if !held
        && verify
        && let Some(e) = ours().find(|e| e.past_roots.iter().any(|r| r == root))
        && matches!(
            e.state,
            OutboxState::Queued | OutboxState::Stale | OutboxState::Held { .. }
        )
    {
        return (verify, Settle::Arrived(e.id.clone()));
    }
    if !held && handing_over {
        return (verify, Settle::Later);
    }
    let keeper = entries.iter().find_map(|e| match &e.state {
        OutboxState::Held {
            holder: h, root: r, ..
        } if r == root && e.contact.0 == for_device => Some(h.0.clone()),
        _ => None,
    });
    let holder = keeper
        .filter(|_| direct)
        .unwrap_or_else(|| holder.to_owned());
    // The last copy gone undelivered: it waits here again, to be held again
    // or sent direct (#321).
    let requeue = match outcome {
        HeldOutcome::Expired => Some(EXPIRED),
        HeldOutcome::Removed => Some(HOLDER_LOST),
        _ => None,
    };
    let last = outcome.is_last();
    let outcome = match outcome {
        HeldOutcome::Delivered => TransferOutcome::Completed,
        HeldOutcome::Declined => TransferOutcome::Declined,
        HeldOutcome::NoAnswer => TransferOutcome::Failed {
            error: CoreError::NoAnswer,
        },
        // Not a "no": the recipient's Waft can't open what an older one sealed.
        HeldOutcome::Outdated => TransferOutcome::Failed {
            error: CoreError::invalid(
                "it was sealed by an older version of Waft: update Waft on your devices and send it again",
            ),
        },
        HeldOutcome::Expired => TransferOutcome::HeldExpired,
        HeldOutcome::Removed => TransferOutcome::HeldRemoved,
    };
    let settle = Settle::Close {
        holder,
        last,
        requeue,
        outcome,
        unverified,
    };
    (verify, settle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contacts::ContactId;
    use crate::outbox::{HeldCopy, WakeStage};
    use iroh::SecretKey;

    const ROOT: &str = "root";
    const HOLDER: &str = "holder";

    fn key(seed: u8) -> SecretKey {
        SecretKey::from_bytes(&[seed; 32])
    }

    fn entry(to: &str, state: OutboxState) -> OutboxEntry {
        OutboxEntry {
            id: OutboxId("e".into()),
            contact: ContactId(to.into()),
            items: Vec::new(),
            state,
            created_at_ms: 0,
            waiting_since_ms: 0,
            note: None,
            drop_folder: None,
            alongside: None,
            wake: WakeStage::None,
            files_gone: false,
            not_saved: false,
            past_roots: Vec::new(),
            maybe_held: Vec::new(),
            delivery: None,
            unsure: None,
            uncounted: true,
        }
    }

    fn held_by(holder: &str, copies: &[&str]) -> OutboxState {
        OutboxState::Held {
            holder: ContactId(holder.into()),
            holder_name: String::new(),
            root: ROOT.into(),
            copies: (copies.iter())
                .map(|c| HeldCopy {
                    holder: ContactId((*c).into()),
                    holder_name: String::new(),
                })
                .collect(),
        }
    }

    fn copying() -> OutboxState {
        OutboxState::Copying {
            holder: ContactId(HOLDER.into()),
            holder_name: String::new(),
            done: 0,
            total: 1,
        }
    }

    /// Decides `outcome` from `holder` for the recipient `to`'s key, with
    /// `receipt` signed by `signer` when given.
    fn decide_for(
        entries: &[OutboxEntry],
        holder: &str,
        outcome: HeldOutcome,
        receipt: Option<&Receipt>,
        cancel: Option<PendingCancel>,
        older_holder: bool,
    ) -> (bool, Settle) {
        let to = key(1).public().to_string();
        let word = Word {
            holder,
            root: ROOT,
            for_device: &to,
            outcome,
            receipt,
        };
        let recipient = [to.clone()];
        let known = Known {
            entries,
            recipient: &recipient,
            recipient_signs: true,
            older_holder,
            cancel,
        };
        decide(&word, known)
    }

    fn to() -> String {
        key(1).public().to_string()
    }

    fn signed() -> Receipt {
        Receipt::sign(&key(1), ROOT, &to())
    }

    fn close(s: Settle) -> (String, TransferOutcome, bool) {
        match s {
            Settle::Close {
                holder,
                outcome,
                unverified,
                ..
            } => (holder, outcome, unverified),
            other => panic!("not closed: {other:?}"),
        }
    }

    #[test]
    fn a_signed_receipt_proves_delivery() {
        let entries = [entry(&to(), held_by(HOLDER, &[]))];
        let receipt = signed();
        let (verify, s) = decide_for(
            &entries,
            HOLDER,
            HeldOutcome::Delivered,
            Some(&receipt),
            None,
            false,
        );
        assert!(verify);
        let (holder, outcome, unverified) = close(s);
        assert_eq!(
            (holder.as_str(), outcome, unverified),
            (HOLDER, TransferOutcome::Completed, false)
        );
    }

    #[test]
    fn a_holders_word_alone_only_says_its_copy_is_gone() {
        let entries = [entry(&to(), held_by(HOLDER, &[]))];
        // Forged: signed by someone else for the recipient.
        let forged = Receipt::sign(&key(9), ROOT, &to());
        for receipt in [None, Some(&forged)] {
            let (verify, s) = decide_for(
                &entries,
                HOLDER,
                HeldOutcome::Delivered,
                receipt,
                None,
                false,
            );
            assert!(!verify);
            assert_eq!(close(s).1, TransferOutcome::HeldRemoved);
        }
    }

    #[test]
    fn an_older_holders_word_stands_unverified() {
        let entries = [entry(&to(), held_by(HOLDER, &[]))];
        let (verify, s) = decide_for(&entries, HOLDER, HeldOutcome::Delivered, None, None, true);
        assert!(!verify);
        assert_eq!(
            close(s),
            (HOLDER.to_owned(), TransferOutcome::Completed, true)
        );
    }

    #[test]
    fn a_receipt_signed_by_a_holder_of_it_proves_nothing() {
        // The recipient's own device holding a copy only passes one on.
        let me = to();
        let entries = [entry(&me, held_by(&me, &[]))];
        let receipt = signed();
        let (verify, s) = decide_for(
            &entries,
            &me,
            HeldOutcome::Delivered,
            Some(&receipt),
            None,
            false,
        );
        assert!(!verify);
        assert_eq!(close(s).1, TransferOutcome::HeldRemoved);
    }

    #[test]
    fn a_pending_cancel_answers_the_end() {
        let cancel = |entry| PendingCancel {
            holder: HOLDER.into(),
            root: ROOT.into(),
            for_device: to(),
            entry,
            told: false,
            at_ms: 0,
        };
        let entries = [];
        let id = OutboxId("cancelled".into());
        let (_, s) = decide_for(
            &entries,
            HOLDER,
            HeldOutcome::Delivered,
            None,
            Some(cancel(Some(id.clone()))),
            true,
        );
        assert_eq!(
            s,
            Settle::Cancelled {
                delivered: Some(id.clone()),
                unverified: true
            }
        );
        // Expired at the holder: the cancelled row stays cancelled.
        let (_, s) = decide_for(
            &entries,
            HOLDER,
            HeldOutcome::Expired,
            None,
            Some(cancel(Some(id))),
            false,
        );
        assert_eq!(
            s,
            Settle::Cancelled {
                delivered: None,
                unverified: false
            }
        );
    }

    #[test]
    fn an_end_during_a_hand_off_waits_for_it_to_record_the_holder() {
        let receipt = signed();
        for state in [
            OutboxState::Queued,
            copying(),
            OutboxState::Delivering {
                transfer: crate::transfer::TransferId("t".into()),
            },
        ] {
            let entries = [entry(&to(), state)];
            // The holder's word, and the recipient's own receipt (#496).
            for (holder, receipt) in [(HOLDER.to_owned(), None), (to(), Some(&receipt))] {
                let (_, s) = decide_for(
                    &entries,
                    &holder,
                    HeldOutcome::Delivered,
                    receipt,
                    None,
                    false,
                );
                assert_eq!(s, Settle::Later, "{:?}", entries[0].state);
            }
        }
    }

    #[test]
    fn a_receipt_for_an_ended_copy_settles_the_entry_that_waits_again() {
        let receipt = signed();
        let decide = |state, receipt| {
            let mut entries = [entry(&to(), state)];
            entries[0].past_roots = vec![ROOT.into()];
            decide_for(
                &entries,
                &to(),
                HeldOutcome::Delivered,
                receipt,
                None,
                false,
            )
            .1
        };
        let other = OutboxState::Held {
            holder: ContactId(HOLDER.into()),
            holder_name: String::new(),
            root: "new".into(),
            copies: Vec::new(),
        };
        for state in [OutboxState::Queued, OutboxState::Stale, other] {
            let arrived = Settle::Arrived(OutboxId("e".into()));
            assert_eq!(decide(state, Some(&receipt)), arrived);
        }
        // A copy or delivery under way says first how it ended, and a word
        // without proof closes nothing.
        assert_eq!(decide(copying(), Some(&receipt)), Settle::Later);
        assert_eq!(decide(OutboxState::Queued, None), Settle::Later);
    }

    #[test]
    fn a_direct_receipt_settles_whichever_holder_keeps_it() {
        let entries = [entry(&to(), held_by(HOLDER, &[]))];
        let receipt = signed();
        let (verify, s) = decide_for(
            &entries,
            &to(),
            HeldOutcome::Delivered,
            Some(&receipt),
            None,
            false,
        );
        assert!(verify);
        assert_eq!(close(s).0, HOLDER);
    }

    #[test]
    fn an_unknown_copys_end_is_told_again() {
        let entries = [entry(&to(), held_by(HOLDER, &[]))];
        let (_, s) = decide_for(&entries, "other", HeldOutcome::Expired, None, None, false);
        assert_eq!(s, Settle::Later);
        // Once listed, its expiry requeues the entry.
        let entries = [entry(&to(), held_by(HOLDER, &["other"]))];
        let (_, s) = decide_for(&entries, "other", HeldOutcome::Expired, None, None, false);
        let Settle::Close { last, requeue, .. } = s else {
            panic!("{s:?}")
        };
        assert!(!last && requeue.is_some());
    }
}
