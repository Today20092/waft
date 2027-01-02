//! The LocalSend adapter: files to and from LocalSend devices. The protocol is
//! PeerDrop's adapter crate `peerdrop-localsend` (ADR 0026), which `localsend`
//! runs. Files are saved as those of a PeerDrop app are, so a sender hears "OK"
//! once its file is in the folder.

use std::collections::HashMap;
use std::sync::Arc;

use peerdrop::wire::{DeclineReason, FailReason};
use peerdrop::{Accepted, Canceller, Event, Events, SendEnd};
use peerdrop_localsend::{Error, Offer, Peer, ReceiveReport};
use tokio::sync::{mpsc, oneshot, watch};

use super::iroh::not_saved;
use super::peerdrop::{Results, events, no_room, sent_items};
use super::wormhole::{outgoing, telling};
use super::{End, Ended, Reporter, Step};
use crate::Inner;
use crate::error::CoreError;
use crate::transfer::{Consent, Content, OfferAnswer, OfferSender, Recipient, Route, item_of_each};

impl Inner {
    /// Sends `content` to a LocalSend device.
    pub(in crate::transfer) async fn send_localsend(
        &self,
        content: &Content,
        peer: Peer,
        cancel: &watch::Receiver<bool>,
        report: &Reporter,
    ) -> Ended {
        report.report(Step::Connecting);
        let files = self.stored_files(content).await?;
        let items = item_of_each(files.iter().map(|(name, ..)| name.as_str()));
        let files = outgoing(self.node.blobs.serving(), files);
        let telling_app = report.clone();
        let events = Events::new(move |event| match event {
            Event::Offered => telling_app.report(Step::Waiting),
            Event::Accepted => {
                telling_app.report(Step::Transferring);
                telling_app.report(Step::Route(Route::Local));
            }
            Event::Progress { done, total } => {
                let total = total.unwrap_or(done);
                telling_app.report(Step::Progress { done, total });
            }
            _ => {}
        });
        let (me, canceller) = (self.localsend_profile(), Canceller::default());
        let device = self.localsend.device.as_ref().ok_or_else(|| {
            CoreError::platform("the saved LocalSend certificate and key could not be used")
        })?;
        let sending = device.send(&me, &peer, None, files, canceller.token(), events);
        let sent = telling(&canceller, cancel, sending).await;
        if sent.declined.is_some() {
            return Ok(End::Declined);
        }
        let ends: Vec<_> = sent.items.iter().map(|item| item.end).collect();
        let ours = sent.cancelled && *cancel.borrow();
        sent_items(&ends, &items, report, ours, || match sent.error {
            Some(Error::PinRequired) => CoreError::PinRequired,
            Some(Error::Busy) => CoreError::Busy,
            Some(Error::Source) => CoreError::storage("a file to send could not be read"),
            _ if ends.contains(&SendEnd::Failed(FailReason::HashMismatch)) => {
                CoreError::network("a file arrived damaged on the device")
            }
            // The crate's errors hold no name, address or token.
            Some(error) => CoreError::network(error.to_string()),
            None if sent.cancelled => CoreError::network("the device stopped the transfer"),
            None if ends.contains(&SendEnd::Skipped) => {
                CoreError::invalid("they took only some of the files")
            }
            None => not_saved(),
        })
    }

    /// Takes an offer of a LocalSend device. Asks the user (always: such a
    /// device can't be a contact), answers on `answer`, and follows the receive
    /// to its `report`. Dropping `answer`'s receiver means the question is over.
    pub(crate) async fn receive_localsend(
        self: Arc<Self>,
        offer: Offer,
        answer: mpsc::Sender<Result<Accepted, DeclineReason>>,
        report: oneshot::Receiver<ReceiveReport>,
    ) {
        // Listed first, so the question can name the sender.
        let from = self.nearby.saw_localsend(&offer.sender);
        let Some(slot) = self.transfers.reserve_offer(&from) else {
            let _ = answer.try_send(Err(DeclineReason::Busy));
            return;
        };
        let listed = self.nearby.list().into_iter().find(|d| d.id == from);
        let sender = listed.map(|d| OfferSender {
            name: d.name,
            photo: d.photo,
            known: false,
            app: None,
        });
        let recipient = Recipient::Nearby {
            device_id: from.clone(),
        };
        let begun = self.begin_peerdrop(recipient.clone(), "", &offer.items, &HashMap::new());
        let Ok((receive, offered)) = begun else {
            let _ = answer.try_send(Err(DeclineReason::Internal));
            return;
        };
        let id = &receive.id.clone();
        let (inner, answer, recipient) = (&self, &answer, &recipient);
        let (offer, offered, from) = (&offer, &offered, &from);
        let carry = |sink: OfferAnswer, cancel: watch::Receiver<bool>| async move {
            let Ok(sink) = sink else {
                let _ = answer.try_send(Err(DeclineReason::UserDeclined));
                return End::Cancelled;
            };
            let leg = |progress: Reporter| async move {
                progress.report(Step::Route(Route::Local));
                let place = inner.place(&sink, from, &offer.id, offered.len(), false);
                let place = match place.await {
                    Ok(place) => place,
                    Err(error) => {
                        let _ = answer.try_send(Err(DeclineReason::Internal));
                        return Err(error.into());
                    }
                };
                let canceller = Canceller::default();
                let mut accepted = Accepted::new(place.destination(), canceller.token());
                accepted.events = events(progress.clone(), 0);
                if answer.try_send(Ok(accepted)).is_err() {
                    return Err(End::Cancelled);
                }
                // None comes if the question ended just before the yes.
                let received = telling(&canceller, &cancel, report).await;
                let received = received.map_err(|_| End::Cancelled)?;
                if let Some(Error::Refused(reason)) = received.error {
                    let error = place.room_error().unwrap_or_else(|| no_room(reason));
                    return Err(error.into());
                }
                let results = Results {
                    items: received.items.into_iter().map(|i| i.result).collect(),
                    cancelled: received.cancelled,
                    error: None,
                };
                (inner.ended(id, &place, results, offered, 0, &progress)).await
            };
            inner.transfers.run_leg(id, recipient, leg).await
        };
        let consent = Consent::Ask {
            slot,
            sender,
            instead_of: None,
            drop_folder: None,
        };
        (self.transfers)
            .run_receive(receive, consent, answer.closed(), carry)
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use SendEnd::{Cancelled, NotDelivered, Received, Skipped, Unconfirmed};

    #[test]
    fn localsend_counts_only_files_the_receiver_took() {
        let reporter = Reporter::new().0;
        let send = |ends: &[SendEnd]| sent_items(ends, &[0, 1], &reporter, false, not_saved);
        assert_eq!(send(&[Skipped, Skipped]), Ok(End::Declined));
        let Err(End::Tallied(_, items)) = send(&[Received, Skipped]) else {
            panic!("missing skipped file");
        };
        assert_eq!((items.delivered, items.skipped), (1, 1));
        let Err(End::Tallied(_, items)) = send(&[NotDelivered, Unconfirmed]) else {
            panic!("missing unanswered upload");
        };
        assert_eq!((items.failed, items.unconfirmed), (1, 1));
        let ends = [Received, Unconfirmed, Cancelled];
        let Err(End::Tallied(_, items)) = sent_items(&ends, &[0, 1, 2], &reporter, true, not_saved)
        else {
            panic!("missing interrupted upload");
        };
        assert_eq!(
            (items.delivered, items.unconfirmed, items.cancelled),
            (1, 1, 1)
        );
    }
}
