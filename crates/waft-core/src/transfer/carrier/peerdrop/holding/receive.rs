//! Authenticate the original sender before consulting the duplicate ledger.
//! The holder never gets to supply the names, sender or save destination.
use super::*;
use crate::ContactId;
use crate::transfer::WITHDRAWN_KEEP;
use n0_future::time::Instant;

impl Inner {
    pub(in crate::transfer::carrier::peerdrop) async fn take_held(
        self: Arc<Self>,
        offer: Incoming,
        answer: mpsc::Sender<std::result::Result<Accepted, DeclineReason>>,
        outcome: oneshot::Receiver<Outcome>,
        heard: Heard,
        msg: Hold,
        proof: Proof,
    ) {
        let refuse = |reason| {
            let _ = answer.try_send(Err(reason));
        };
        let Gate::Open { instead_of, .. } = msg.gate(&self, offer.conn.remote_id()) else {
            return refuse(DeclineReason::Unauthorized);
        };
        let Some(sizes) = msg.sizes(&offer) else {
            return refuse(DeclineReason::ManifestInvalid);
        };
        let files = sizes
            .into_iter()
            .map(|n| (String::new(), n))
            .collect::<Vec<_>>();
        let Ok(root) = msg.id.parse() else {
            return refuse(DeclineReason::Unauthorized);
        };
        let Ok(opened) = self.open_sealed(&msg.header, root, &files) else {
            return refuse(DeclineReason::Unauthorized);
        };
        let sender = opened.sender;
        let Ok(contact) = self.usable_contact(&ContactId(sender.to_string())) else {
            return refuse(DeclineReason::Unauthorized);
        };
        let (id, target) = (&msg.id, &msg.target);
        let received = || {
            self.receipt_to_sender(sender, id, target);
            let end = HoldRequest::Ended {
                root: id.clone(),
                for_device: target.clone(),
                outcome: HeldOutcome::Delivered,
                receipt: self.held_receipt(id, target),
                outdated: false,
            };
            if let Some((_, body)) = x_hold::message(&end) {
                let _ = proof.send(body);
            }
        };
        let guard = match self.held_receives.begin(id, target, instead_of.is_none()) {
            Ok(guard) => guard,
            Err(false) => return refuse(DeclineReason::Busy),
            Err(true) => {
                received();
                return refuse(DeclineReason::DeliveryConflict);
            }
        };
        let same = opened
            .delivery
            .as_deref()
            .map(|d| format!("same {sender} {d}"))
            .or_else(|| opened.plain.map(|plain| format!("same {sender} {plain}")));
        // A standby shares the direct attempt's answer. For a send that
        // only went through holders, every copy has the same sealed root.
        let attempt = opened.standby.unwrap_or_else(|| format!("held {id}"));
        if self.held_receives.declined(&sender.to_string(), &attempt) {
            return refuse(DeclineReason::UserDeclined);
        }
        if let Some(key) = same
            && let Some(got) = self.held_receives.state(&key)
        {
            if got {
                guard.got_held(target);
                received();
                return refuse(DeclineReason::DeliveryConflict);
            }
            return refuse(DeclineReason::Busy);
        }
        let Some(slot) = self.transfers.reserve_offer(&offer.peer) else {
            return refuse(DeclineReason::Busy);
        };
        let from = Recipient::Contact {
            id: contact.id.clone(),
        };
        let plain = offer
            .items
            .iter()
            .zip(opened.files)
            .map(|(item, (path, size))| Item {
                kind: ItemKind::File,
                id: item.id.clone(),
                path: Some(path),
                size: Some(size),
                ..Item::default()
            })
            .collect::<Vec<_>>();
        let Ok((receive, offered)) = self.begin_peerdrop(from.clone(), "", &plain, &HashMap::new())
        else {
            return refuse(DeclineReason::Busy);
        };
        let name = OfferSender {
            name: contact.name.clone(),
            photo: contact.photo.clone(),
            known: true,
            app: None,
        };
        let target_here = instead_of.is_none();
        let (consent, _, _auto) =
            self.consent(slot, Some(&contact), false, None, Some(name), instead_of);
        let inner = &self;
        let transfer = &receive.id.clone();
        let gone = async {
            answer.closed().await;
            let delivered = lock(&heard.told).taken.contains(&offer.delivery_id);
            let mut withdrawn = lock(&inner.transfers.withdrawn);
            withdrawn.retain(|_, (_, at)| at.elapsed() < WITHDRAWN_KEEP);
            withdrawn.insert(transfer.clone(), (delivered, Instant::now()));
            inner.history.forget(transfer);
        };
        let (answer, offer, guard) = (&answer, &offer, &guard);
        let carry = |sink: crate::transfer::OfferAnswer, cancel: watch::Receiver<bool>| async move {
            let Ok(sink) = sink else {
                // "Leave it for my phone" on another device isn't a no.
                if target_here && sink == Err(true) {
                    inner
                        .sync_decline(&sender.to_string(), &attempt, msg.expires_at_ms)
                        .await;
                }
                refuse(DeclineReason::UserDeclined);
                return End::Cancelled;
            };
            let sink = inner.sender_sink(Some(&contact), sink, false).await;
            let leg = |report: Reporter| async move {
                let place = inner
                    .place(&sink, &offer.peer, &offer.delivery_id, plain.len(), false)
                    .await?;
                if matches!(place, Place::Host(_)) {
                    offer.conn.set_receive_window(net::ALL_STREAMS.into());
                }
                let to = destination::opening(place.destination(), opened.key, plain);
                let canceller = Canceller::default();
                let mut accepted = Accepted::new(to, canceller.token());
                accepted.events = events(report.clone(), msg.size);
                answer.try_send(Ok(accepted)).map_err(|_| End::Cancelled)?;
                let (done, _) = inner
                    .with_route(&offer.conn, &report, canceller, &cancel, false, outcome)
                    .await;
                let result = done
                    .map_err(|_| CoreError::network("the holder left"))?
                    .map_err(no_room)?;
                inner
                    .ended(transfer, &place, result, &offered, 0, &report)
                    .await
            };
            let end = inner.transfers.run_leg(transfer, &from, leg).await;
            if end == End::Done {
                guard.got_held(target);
                received();
            }
            end
        };
        self.transfers
            .run_receive(receive, consent, gone, carry)
            .await;
    }
}
