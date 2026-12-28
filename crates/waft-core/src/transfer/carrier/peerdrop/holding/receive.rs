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
        let Some(conn) = offer.conn.iroh() else {
            return refuse(DeclineReason::Unsupported);
        };
        let Gate::Open { instead_of, .. } = msg.gate(&self, conn.remote_id()) else {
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
        let received = |here: bool| {
            if here {
                self.receipt_to_sender(sender, id, target);
            }
            let end = HoldRequest::Ended {
                root: id.clone(),
                for_device: target.clone(),
                outcome: HeldOutcome::Delivered,
                receipt: if here {
                    self.held_receipt(id, target)
                } else {
                    None
                },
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
                received(true);
                return refuse(DeclineReason::DeliveryConflict);
            }
        };
        let scope = crate::transfer::held_receive::scope(&contact, target);
        let same = opened
            .delivery
            .as_deref()
            .map(|d| crate::transfer::held_receive::delivery_key(&scope, d, opened.plain))
            .or_else(|| opened.plain.map(|plain| format!("same {scope} {plain}")));
        // A standby shares the direct attempt's answer. For a send that
        // only went through holders, every copy has the same sealed root.
        let attempt = opened.standby.unwrap_or_else(|| format!("held {id}"));
        let ledger = &self.held_receives;
        // Before sync a decline was local and had no target. Never apply
        // it to a separate device's leg or to a single-device offer.
        let shared_here = opened.shared && instead_of.is_none();
        let declined = || {
            ledger.declined(&scope, &attempt)
                || (shared_here && ledger.declined_before_sync(&sender.to_string(), &attempt))
        };
        let decline = || self.sync_decline(&scope, &attempt);
        if declined() {
            if let Err(e) = decline().await {
                log::warn!("could not extend decline: {e}");
                return refuse(DeclineReason::Internal);
            }
            return refuse(DeclineReason::UserDeclined);
        }
        let legacy = opened
            .delivery
            .as_ref()
            .map(|d| format!("same {scope} {d}"));
        // One taken direct is known by its delivery alone when it went out unread.
        let elsewhere = || {
            ledger.elsewhere(id, target, same.as_deref())
                || ledger.elsewhere(id, target, legacy.as_deref())
        };
        let copy = match same
            .as_deref()
            .map(|key| {
                if let Some(old) = legacy.as_deref()
                    && old != key
                    && let Some(saved) = ledger.state(old)
                {
                    return Err(saved);
                }
                ledger.reserve_copy(key)
            })
            .transpose()
        {
            Ok(copy) => copy,
            Err(true) => {
                if let Err(e) = guard.got_held(target) {
                    log::warn!("could not record held receipt: {e}");
                    return refuse(DeclineReason::Internal);
                }
                received(true);
                return refuse(DeclineReason::DeliveryConflict);
            }
            Err(false) => return refuse(DeclineReason::Busy),
        };
        if elsewhere() {
            received(false);
            return refuse(DeclineReason::DeliveryConflict);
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
            tokio::select! {
                _ = answer.closed() => {},
                _ = ledger.until_answered(|| declined() || elsewhere()) => {},
            }
            let delivered = lock(&heard.told).taken.contains(&offer.delivery_id);
            let mut withdrawn = lock(&inner.transfers.withdrawn);
            withdrawn.retain(|_, (_, at)| at.elapsed() < WITHDRAWN_KEEP);
            withdrawn.insert(transfer.clone(), (delivered, Instant::now()));
            inner.history.forget(transfer);
        };
        let (answer, offer, guard, same) = (&answer, &offer, &guard, same.as_deref());
        let carry = |sink: crate::transfer::OfferAnswer, cancel: watch::Receiver<bool>| async move {
            // Recheck even after Accept: the sync can win while the
            // question and its answer are both ready.
            if elsewhere() {
                received(false);
                refuse(DeclineReason::DeliveryConflict);
                return End::Cancelled;
            }
            let sink = if declined() { Err(true) } else { sink };
            let Ok(sink) = sink else {
                // "Leave it for my phone" on another device isn't a no.
                if (declined() || (target_here && sink == Err(true)))
                    && let Err(e) = decline().await
                {
                    refuse(DeclineReason::Internal);
                    return End::Failed(e);
                }
                refuse(DeclineReason::UserDeclined);
                return End::Cancelled;
            };
            let sink = inner.sender_sink(Some(&contact), sink, false).await;
            let leg = |report: Reporter| async move {
                // The same send is arriving from its sender: the holder asks
                // again later, and hears then that it is here.
                let saving = match same {
                    Some(key) => match ledger.save_copy(key) {
                        Some(saving) => Some(saving),
                        None => {
                            inner.history.forget(transfer);
                            refuse(DeclineReason::Busy);
                            return Err(End::Cancelled);
                        }
                    },
                    None => None,
                };
                let place = inner
                    .place(&sink, &offer.peer, &offer.delivery_id, plain.len(), false)
                    .await?;
                if matches!(place, Place::Host(_)) {
                    conn.set_receive_window(net::ALL_STREAMS.into());
                }
                let to = destination::opening(place.destination(), opened.key, plain);
                let canceller = Canceller::default();
                let mut accepted = Accepted::new(to, canceller.token());
                accepted.events = events(report.clone(), msg.size);
                answer.try_send(Ok(accepted)).map_err(|_| End::Cancelled)?;
                let (done, _) = inner
                    .with_route(conn, &report, canceller, &cancel, false, outcome)
                    .await;
                let result = done
                    .map_err(|_| CoreError::network("the holder left"))?
                    .map_err(no_room)?;
                inner
                    .ended(transfer, &place, result, &offered, 0, &report)
                    .await?;
                // An old seal without a delivery id may be an intentional
                // second send of the same bytes. Only remember its own root.
                if opened.delivery.is_some()
                    && let Some(copy) = copy
                {
                    inner.sync_save(copy.got_direct()?).await;
                }
                inner.sync_save(guard.got_held(target)?).await;
                drop(saving);
                received(true);
                Ok(End::Done)
            };
            inner.transfers.run_leg(transfer, &from, leg).await
        };
        self.transfers
            .run_receive(receive, consent, gone, carry)
            .await;
    }
}
