//! A holder commits the entire set or none. A recipient feeds authenticated
//! plaintext to the same folder or host writer a direct transfer would use.
use super::*;
use crate::held::Files;
use crate::holding::HoldWork;
use crate::seal::{ContentKey, Decryptor};

struct Reservation {
    inner: Arc<Inner>,
    files: Files,
    sizes: Vec<u64>,
    _work: HoldWork,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.inner.held.abandon(&self.files);
    }
}

#[cfg(target_family = "wasm")]
pub(super) fn keeping(
    _: Arc<Inner>,
    _: &Incoming,
    _: Hold,
    _: HeldFor,
    _: Vec<u64>,
) -> std::result::Result<Box<dyn Destination>, DeclineReason> {
    Err(DeclineReason::Unsupported)
}

#[cfg(not(target_family = "wasm"))]
pub(super) fn keeping(
    inner: Arc<Inner>,
    offer: &Incoming,
    msg: Hold,
    group: HeldFor,
    sizes: Vec<u64>,
) -> std::result::Result<Box<dyn Destination>, DeclineReason> {
    let files = Files::new();
    let held = &inner.held;
    let dir = held.directory(&files).ok_or(DeclineReason::StorageFull)?;
    let settings = inner.settings.get();
    let from = msg.header.sender().to_string();
    let (root, target) = (&msg.id, &msg.target);
    // A person's devices count as one, or each would bring its own share.
    let contact = (!inner.group.is_member(&from)).then(|| {
        let known = inner.contacts.get(&crate::ContactId(from.clone()));
        let others = known.map(|c| inner.person_devices(&c)).unwrap_or_default();
        std::iter::once(from.clone())
            .chain(others.into_iter().map(|d| d.id.0))
            .collect()
    });
    held.admit_record(
        root.clone(),
        from.clone(),
        target.clone(),
        msg.size,
        group,
        settings.hold_keep_days,
        settings.hold_limit_bytes,
        Some(msg.header),
        msg.also,
        Some(crate::held::HandOff {
            expires_at_ms: msg.expires_at_ms,
            files: files.clone(),
            standby: msg.standby,
            relay: (from != offer.peer).then(|| offer.peer.clone()),
            push: (group == HeldFor::MyDevices)
                .then_some(msg.push)
                .flatten()
                .filter(|p| crate::waft_profile::valid_push_id(p)),
            contact,
        }),
    )
    .map_err(|_| DeclineReason::StorageFull)?;
    let reservation = Reservation {
        inner: inner.clone(),
        files,
        sizes,
        _work: HoldWork::start(&inner),
    };
    let folder = peerdrop::Folder::open(dir, peerdrop::FolderOptions::default())
        .map_err(|_| DeclineReason::StorageFull)?;
    let to = folder.delivery(&offer.peer, &offer.delivery_id);
    Ok(Box::new(Ciphertext {
        to: Box::new(to),
        keeping: Some(Arc::new(reservation)),
        opening: None,
    }))
}

pub(super) fn opening(
    to: Box<dyn Destination>,
    key: ContentKey,
    items: Vec<Item>,
) -> Box<dyn Destination> {
    Box::new(Ciphertext {
        to,
        keeping: None,
        opening: Some((key, items)),
    })
}

struct Ciphertext {
    to: Box<dyn Destination>,
    keeping: Option<Arc<Reservation>>,
    opening: Option<(ContentKey, Vec<Item>)>,
}

impl Destination for Ciphertext {
    fn prepare(&self, items: &[Item]) -> BoxFuture<std::result::Result<(), DeclineReason>> {
        match &self.opening {
            Some((_, plain)) => self.to.prepare(plain),
            None => self.to.prepare(items),
        }
    }
    fn partial(&self, _: &Item) -> BoxFuture<Option<(u64, SourceReader)>> {
        Box::pin(async { None })
    }
    fn open(
        &self,
        item: &Item,
        offset: u64,
    ) -> BoxFuture<std::result::Result<Box<dyn ItemWriter>, FailReason>> {
        let Some((key, plain)) = &self.opening else {
            return self.to.open(item, offset);
        };
        let index = item
            .path
            .as_ref()
            .and_then(|name| name.parse::<usize>().ok());
        let Some((i, file)) = index.and_then(|i| Some((i, plain.get(i)?))) else {
            return Box::pin(async { Err(FailReason::NotSaved) });
        };
        let open = self.to.open(file, 0);
        let id = item.id.clone();
        let decrypt = Decryptor::new(key, i as u32);
        Box::pin(async move {
            Ok(Box::new(OpenFile {
                id,
                writer: open.await?,
                decrypt,
            }) as Box<dyn ItemWriter>)
        })
    }
    fn dir(&self, item: &Item) -> BoxFuture<ItemResult> {
        self.to.dir(item)
    }
    fn text(&self, item: &Item) -> BoxFuture<ItemResult> {
        self.to.text(item)
    }
    fn discard_partials(&self) -> BoxFuture<()> {
        self.to.discard_partials()
    }
    fn finish(&self, whole: bool) -> BoxFuture<std::result::Result<(), FailReason>> {
        let finish = self.to.finish(whole);
        let keeping = self.keeping.clone();
        Box::pin(async move {
            finish.await?;
            if whole && let Some(r) = keeping {
                r.inner
                    .held
                    .publish(&r.files, r.sizes.clone())
                    .map_err(|_| FailReason::NotSaved)?;
                #[cfg(test)]
                if r.inner.lose_hold_done.swap(false, Ordering::SeqCst) {
                    return Err(FailReason::NotSaved);
                }
            }
            Ok(())
        })
    }
}

struct OpenFile {
    id: String,
    writer: Box<dyn ItemWriter>,
    decrypt: Decryptor,
}

impl ItemWriter for OpenFile {
    fn write(&mut self, bytes: bytes::Bytes) -> BoxFuture<std::result::Result<(), FailReason>> {
        match self.decrypt.update(&bytes) {
            Ok(plain) if plain.is_empty() => Box::pin(async { Ok(()) }),
            Ok(plain) => self.writer.write(plain.into()),
            Err(_) => Box::pin(async { Err(FailReason::HashMismatch) }),
        }
    }
    fn commit(self: Box<Self>, intent: Intent) -> BoxFuture<ItemResult> {
        Box::pin(async move {
            let Self {
                id,
                mut writer,
                decrypt,
            } = *self;
            let result = match decrypt.finish() {
                Ok(last) => writer.write(last.into()).await,
                Err(_) => Err(FailReason::HashMismatch),
            };
            if let Err(reason) = result {
                writer.discard().await;
                return ItemResult::failed(&id, reason);
            }
            writer.commit(intent).await
        })
    }
    fn discard(self: Box<Self>) -> BoxFuture<()> {
        self.writer.discard()
    }
    fn keep(self: Box<Self>) -> BoxFuture<()> {
        self.discard()
    }
}
