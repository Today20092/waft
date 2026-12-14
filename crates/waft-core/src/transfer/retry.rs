//! Retry failed (#593): another attempt at a send for the recipients it
//! failed for, with only the failed items where their device named them.
//! History decides who that is and gives each recipient one attempt at a time,
//! so Send, History and a notification can all start it at once. The attempt
//! carries the send's delivery id (ADR 0020); its end is folded into the row of
//! that send, which stays the one that counts.

use std::collections::BTreeMap;
use std::sync::Arc;

use iroh_blobs::format::collection::Collection;
use serde::{Deserialize, Serialize};
use specta::Type;

use super::content::picked;
use super::delivery::MAX_ITEMS;
use super::result::failed_items;
use super::{
    Content, Delivery, ItemEnd, Recipient, RecipientResult, SendItem, TransferId, item_of_each,
};
use crate::Inner;
use crate::error::{CoreError, Result};
use crate::history::HistoryEntry;
use crate::outbox::OutboxId;
use crate::platform::Notification;

/// Where a send's further attempts stand, in its History row.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Retries {
    /// Who Retry failed goes to: it failed for them, and no attempt runs.
    pub to: Vec<Recipient>,
    /// Who another attempt is under way for, running or in the Outbox. Their
    /// result stays as it was until that ends.
    pub running: Vec<Recipient>,
    /// The rows of attempts that ended: their results are in this row.
    pub rows: Vec<TransferId>,
    /// The items that failed, by `recipient_key`, where they can go alone.
    #[serde(default)]
    #[specta(skip)]
    pub(crate) left: BTreeMap<String, Left>,
    /// Each recipient's last attempt, by `recipient_key`.
    #[serde(default)]
    #[specta(skip)]
    pub(crate) attempts: BTreeMap<String, Attempt>,
}

/// The items of a send that failed, by their place in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Left {
    pub items: Vec<u32>,
    /// The root these items have on their own: a file that changed since gives
    /// another. Empty when only their names and sizes are known.
    pub root: String,
}

/// Who an attempt was started for, and the items it is for where not all.
pub(crate) type Claimed = Vec<(Recipient, Option<Left>)>;

/// One more attempt for one recipient. What it set out from is kept, so its
/// end, and a later word on that, never loses what had arrived before.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Attempt {
    pub was: RecipientResult,
    /// `was`'s failed items.
    pub left: Option<Left>,
    /// Whether it sends only those.
    pub part: bool,
    /// The Outbox has it: gone from there without an end, it was discarded.
    pub queued: bool,
    /// The row that recorded its end, and the recipient as named there:
    /// another device of the same person may have taken it (#309).
    pub ended: Option<(TransferId, Recipient)>,
}

/// One recipient's new attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
pub struct Retried {
    pub to: Recipient,
    /// `None` for an offline Contact.
    pub transfer: Option<TransferId>,
    /// The Outbox entry it waits in, for an offline Contact.
    pub entry: Option<OutboxId>,
}

impl Attempt {
    /// How the recipient stands now that this attempt ended as `got`, with
    /// `got_left` of its items failed.
    pub(crate) fn result(
        &self,
        got: &RecipientResult,
        got_left: Option<&Left>,
    ) -> (RecipientResult, Option<Left>) {
        let kept = || (self.was.clone(), self.left.clone());
        // An earlier attempt arrived after all.
        if self.was.delivery.arrived() {
            return kept();
        }
        let saved = |r: &RecipientResult| r.items.map_or(0, |i| i.delivered);
        let (true, Some(sent), Some(mut items)) = (self.part, &self.left, self.was.items) else {
            return match got.delivery {
                d if d.arrived() => (got.clone(), None),
                Delivery::Partial if saved(got) > saved(&self.was) => {
                    (got.clone(), got_left.cloned())
                }
                // Nothing more arrived: that takes back neither what did
                // before, nor that it may have.
                _ if matches!(self.was.delivery, Delivery::Partial | Delivery::Unconfirmed) => {
                    kept()
                }
                _ => (got.clone(), got_left.cloned()),
            };
        };
        let count = sent.items.len() as u32;
        items.failed = items.failed.saturating_sub(count);
        let mut left = None;
        match (got.delivery, got.items) {
            (d, _) if d.arrived() => items.delivered += count,
            (_, Some(part)) => {
                items.delivered += part.delivered;
                items.skipped += part.skipped;
                items.failed += part.failed;
                items.unconfirmed += part.unconfirmed;
                items.cancelled += part.cancelled;
                left = got_left.map(|l| Left {
                    items: (l.items.iter())
                        .filter_map(|i| sent.items.get(*i as usize).copied())
                        .collect(),
                    root: l.root.clone(),
                });
            }
            (Delivery::Unconfirmed, _) => items.unconfirmed += count,
            // They said no to these: left out on purpose.
            (Delivery::Declined, _) => items.skipped += count,
            (Delivery::Cancelled, _) => items.cancelled += count,
            _ => {
                items.failed += count;
                left = self.left.clone();
            }
        }
        (items.into(), left)
    }
}

impl Inner {
    /// The failed items of `content`, as one of its receivers reported its
    /// `ends`, with the root they have on their own.
    pub(super) async fn left_of(&self, content: &Content, ends: &[ItemEnd]) -> Option<Left> {
        // Sealed names say nothing, and a very long list isn't kept.
        if content.sealed.is_some() || ends.len() > MAX_ITEMS {
            return None;
        }
        let items = failed_items(content.items.len() as u32, ends);
        let store = self.node.blobs.serving();
        let all = Collection::load(content.root, store).await.ok()?;
        let of_each = item_of_each(all.iter().map(|(name, _)| name.as_str()));
        let failed: Collection = (all.into_iter().zip(of_each))
            .filter(|(_, item)| items.contains(item))
            .map(|(file, _)| file)
            .collect();
        let root = failed.store(store).await.ok()?.hash().to_string();
        (!items.is_empty()).then_some(Left { items, root })
    }

    /// Another attempt for `to`, or for everyone the send `id` failed for, of
    /// those Retry failed goes to ([`Retries::to`]). Empty when there is nobody:
    /// each has an attempt already, or needs none. Fails with `filesGone` or
    /// `filesChanged`, sending nothing, when what failed can't go as it was.
    pub(crate) async fn retry_failed(
        self: &Arc<Self>,
        id: &TransferId,
        to: Option<Vec<Recipient>>,
    ) -> Result<Vec<Retried>> {
        let (row, claimed) = self.history.claim_failed(id, to.as_deref())?;
        // Those who miss the same items share a transfer.
        let mut groups: Vec<(Option<Left>, Vec<Recipient>)> = Vec::new();
        for (to, left) in &claimed {
            match groups.iter_mut().find(|(l, _)| l == left) {
                Some((_, all)) => all.push(to.clone()),
                None => groups.push((left.clone(), vec![to.clone()])),
            }
        }
        let mut ready = Vec::new();
        for (left, to) in groups {
            match self.read_again(&row, left, &to).await {
                Ok((items, content)) => ready.push((items, content, to)),
                Err(error) => {
                    let all: Vec<_> = claimed.into_iter().map(|(to, _)| to).collect();
                    self.history.release(&row.id, &all);
                    return Err(error);
                }
            }
        }
        let mut retried = Vec::new();
        let mut failed = None;
        for (items, content, to) in ready {
            let (now, offline) = self.split_offline(to.clone(), false);
            let delivery = content.delivery.clone();
            let content = (!now.is_empty()).then_some(content);
            match self.start(content, items, now, offline, None, delivery) {
                Ok(sent) => retried.extend(to.into_iter().map(|to| {
                    let entry = (sent.queued.iter())
                        .find(|e| matches!(&to, Recipient::Contact { id } if *id == e.contact))
                        .map(|e| e.id.clone());
                    Retried {
                        transfer: sent.transfer.clone().filter(|_| entry.is_none()),
                        entry,
                        to,
                    }
                })),
                Err(error) => {
                    self.history.release(&row.id, &to);
                    failed = Some(error);
                }
            }
        }
        if !retried.is_empty() {
            // Its notification, if any, still offers this.
            for id in [id, &row.id] {
                self.platform
                    .notify(Notification::OfferClosed { id: id.clone() });
            }
        }
        match failed {
            Some(error) if retried.is_empty() => Err(error),
            _ => Ok(retried),
        }
    }

    /// Reads what `row` sent, or only the items `left`, once more, and checks
    /// it is still the same.
    async fn read_again(
        &self,
        row: &HistoryEntry,
        left: Option<Left>,
        to: &[Recipient],
    ) -> Result<(Vec<SendItem>, Content)> {
        let sent = row.delivery.as_ref();
        let (items, root) = match &left {
            Some(left) => (picked(&row.sources, &left.items)?, left.root.as_str()),
            None => (row.sources.clone(), sent.map_or("", |d| &d.root)),
        };
        let (items, missing) = self.still_there(items).await;
        if !missing.is_empty() || items.is_empty() {
            return Err(CoreError::FilesGone);
        }
        let mut content = self.content_for(&items, to).await?;
        let same = if root.is_empty() || !content.read() {
            // Nobody kept which bytes they were: their sizes must do.
            let was = |i: usize| left.as_ref().map_or(i, |l| l.items[i] as usize);
            (content.items.iter().enumerate())
                .all(|(i, now)| (row.items.get(was(i))).is_some_and(|was| was.size == now.size))
        } else {
            content.root.to_string() == root
        };
        if !same {
            return Err(CoreError::FilesChanged);
        }
        content.delivery = sent.map(|d| d.id.clone());
        Ok((items, content))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transfer::ItemTally;

    /// Ten items, seven saved, two left out, and one tried again: whatever
    /// its end, the nine others stand (#593).
    #[test]
    fn an_attempt_at_one_item_changes_only_that_one() {
        let was = ItemTally {
            total: 10,
            delivered: 7,
            skipped: 2,
            failed: 1,
            ..ItemTally::default()
        };
        let left = Some(Left {
            items: vec![8],
            root: "r".into(),
        });
        let attempt = Attempt {
            was: was.into(),
            left: left.clone(),
            part: true,
            queued: false,
            ended: None,
        };
        use Delivery::*;
        for (got, delivery, counts, again) in [
            (Delivered, Delivered, (8, 2, 0, 0, 0), None),
            (Failed, Partial, (7, 2, 1, 0, 0), left),
            (Unconfirmed, Partial, (7, 2, 0, 1, 0), None),
            (Declined, Delivered, (7, 3, 0, 0, 0), None),
            (Cancelled, Partial, (7, 2, 0, 0, 1), None),
        ] {
            let (result, left) = attempt.result(&got.into(), None);
            let i = result.items.unwrap();
            assert_eq!(result.delivery, delivery, "{got:?}");
            let now = (i.delivered, i.skipped, i.failed, i.unconfirmed, i.cancelled);
            assert_eq!(now, counts, "{got:?}");
            assert_eq!(left, again, "{got:?}");
        }
        // The whole send tried again failed: what had arrived still counts.
        let whole = Attempt {
            part: false,
            ..attempt
        };
        assert_eq!(whole.result(&Failed.into(), None).0, was.into());
    }
}
