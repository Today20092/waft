//! Where a receive's files land, and what a taken name becomes.
//!
//! A [`Target`] is one receive's destination, whatever the host: a folder the
//! core writes itself (desktop), or a [`FileSink`] the host writes (the page in
//! the browser, a folder only Android's storage APIs reach). The receive asks
//! it which names exist and writes through it. [`names`] decides, once for
//! every host, what happens to a name that is taken: the user is asked replace
//! or keep both, and keep both numbers the new file past anything there.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use iroh_blobs::Hash;

use super::carrier::Ended;
use super::numbered;
use crate::error::{CoreError, Result};
use crate::platform::{FileSink, lock};
use crate::seal::ContentKey;
use crate::text::safe_relative_path;

/// One receive's destination.
pub(crate) enum Target {
    /// A folder the core writes (desktop). Files move out of the blob store,
    /// so a big one is never on disk twice.
    Folder(PathBuf),
    /// A destination the host writes: the page, or an Android folder.
    /// `folder` is what to show when several files land.
    Host {
        sink: Arc<dyn FileSink>,
        // The browser streams, never saves from the store, so never shows a folder.
        #[cfg_attr(target_family = "wasm", allow(dead_code))]
        folder: Option<String>,
    },
}

impl Target {
    /// Whether a file is already at `name` (relative, `/`-separated).
    pub(crate) async fn exists(&self, name: &str) -> Result<bool> {
        match self {
            Self::Folder(dir) => Ok(in_folder(dir, name)?.exists()),
            Self::Host { sink, .. } => sink.exists(name.to_owned()).await,
        }
    }

    /// Where the file at `name` is when it already holds exactly `hash`'s
    /// bytes, `max` at most; `None` when it differs or can't be read back.
    async fn same(&self, name: &str, hash: Hash, max: u64) -> Option<String> {
        let existing = match self {
            Self::Folder(dir) => {
                let path = in_folder(dir, name).ok()?;
                let file = std::fs::File::open(&path).ok()?;
                crate::platform::Existing {
                    at: path.to_string_lossy().into_owned(),
                    len: file.metadata().ok()?.len(),
                    bytes: Box::new(file),
                }
            }
            Self::Host { sink, .. } => sink.existing(name.to_owned()).await.ok()??,
        };
        // Size first: a file too big to be this one costs no hashing.
        // shortcut: `max` is the whole receive, as a streamed receive learns each
        // size only as it arrives; pass exact sizes if hashing before the question drags.
        if existing.len > max {
            return None;
        }
        same_bytes(existing.bytes, hash)
            .await
            .then_some(existing.at)
    }

    /// Whether a folder stands at `name`: no file can replace it, so the file
    /// is numbered instead of failing after the download.
    fn is_folder(&self, name: &str) -> bool {
        // shortcut: a *file* where an incoming folder goes ("Trip" vs "Trip/a.jpg")
        // still fails at save; number the folder too if that comes up.
        match self {
            Self::Folder(dir) => in_folder(dir, name).is_ok_and(|path| path.is_dir()),
            Self::Host { .. } => false,
        }
    }

    /// The folder files land in, which names in it are reserved under.
    pub(crate) fn folder(&self) -> Option<String> {
        match self {
            Self::Folder(dir) => Some(dir.to_string_lossy().into_owned()),
            Self::Host { folder, .. } => folder.clone(),
        }
    }

    /// The host's sink, which a receive streams into.
    pub(crate) fn sink(&self) -> Option<&Arc<dyn FileSink>> {
        match self {
            Self::Folder(_) => None,
            Self::Host { sink, .. } => Some(sink),
        }
    }

    /// Writes stored files under the names [`names`] chose, each replacing
    /// any file there. Returns what to show: the file when there is one, else
    /// the folder.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) async fn save(
        &self,
        store: &iroh_blobs::api::Store,
        leases: &super::store::Leases,
        files: Vec<(String, Hash)>,
        here: &[Option<String>],
        key: Option<ContentKey>,
    ) -> Result<Option<String>> {
        match self {
            Self::Folder(dir) => save_in_folder(dir, store, leases, files, here, key).await,
            Self::Host { sink, folder } => {
                let mut saved = Vec::new();
                for (index, (name, hash)) in files.into_iter().enumerate() {
                    if let Some(at) = &here[index] {
                        saved.push(Some(at.clone()));
                        continue;
                    }
                    sink.open(name).await?;
                    let mut pieces = Pieces::new(store, hash, key, index);
                    let written = match copy(&mut pieces, &**sink).await {
                        Ok(()) => sink.close().await,
                        Err(e) => Err(e),
                    };
                    match written {
                        Ok(at) => saved.push(at),
                        // An unfinished file is dropped, never left looking complete.
                        Err(e) => {
                            let _ = sink.abort().await;
                            return Err(e);
                        }
                    }
                }
                sink.finish().await?;
                Ok(match saved.as_slice() {
                    [one] => one.clone(),
                    _ => folder.clone(),
                })
            }
        }
    }

    #[cfg(target_family = "wasm")]
    pub(crate) async fn save(
        &self,
        _: &iroh_blobs::api::Store,
        _: &super::store::Leases,
        _: Vec<(String, Hash)>,
        _: &[Option<String>],
        _: Option<ContentKey>,
    ) -> Result<Option<String>> {
        Err(CoreError::unimplemented(
            "saving a stored receive in the browser",
        ))
    }
}

/// Names chosen by receives still saving, per folder (lowercase): the next
/// receive into that folder treats them as taken.
#[derive(Default)]
pub(crate) struct Reservations {
    names: std::sync::Mutex<HashMap<String, HashSet<String>>>,
    /// One receive chooses names at a time; never held across a question.
    choosing: tokio::sync::Mutex<()>,
}

impl Reservations {
    fn has(&self, folder: Option<&String>, name: &str) -> bool {
        folder.is_some_and(|f| {
            lock(&self.names)
                .get(f)
                .is_some_and(|s| s.contains(&name.to_lowercase()))
        })
    }
}

/// One receive's chosen names, reserved until it is dropped (saved or failed).
pub(crate) struct Reservation<'a> {
    all: &'a Reservations,
    folder: Option<String>,
    names: Vec<String>,
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        let Some(folder) = &self.folder else { return };
        let mut all = lock(&self.all.names);
        if let Some(set) = all.get_mut(folder) {
            for name in &self.names {
                set.remove(name);
            }
            if set.is_empty() {
                all.remove(folder);
            }
        }
    }
}

/// The names `files` are saved under in `target`. A taken name whose file
/// already holds the same bytes (`same_within`: the most a file can be,
/// `None` when the hashes can't match, as in a sealed send) isn't taken: its
/// file is left as it is, and `here` says where it is, beside the names.
/// When any other is taken, `ask` gets those names and answers replace
/// (`true`) or keep both; keep both gives each taken file the first
/// "name (n).ext" free in the target and unused by this receive. A name
/// another receive reserved, or one saved since the question, is numbered
/// without asking. Keep the returned reservation until the files are saved.
pub(crate) async fn names<'r, Ask, Asked>(
    target: &Target,
    files: Vec<(String, Hash)>,
    same_within: Option<u64>,
    ask: Ask,
    reserved: &'r Reservations,
) -> Ended<(Vec<(String, Hash)>, Vec<Option<String>>, Reservation<'r>)>
where
    Ask: FnOnce(Vec<String>) -> Asked,
    Asked: Future<Output = Ended<bool>>,
{
    let mut taken = Vec::new();
    let mut here = vec![None; files.len()];
    for (index, (name, hash)) in files.iter().enumerate() {
        if !target.exists(name).await? {
            continue;
        }
        here[index] = match same_within {
            Some(max) => target.same(name, *hash, max).await,
            None => None,
        };
        if here[index].is_none() {
            taken.push(name.clone());
        }
    }
    let replace = taken.is_empty() || ask(taken.clone()).await?;
    let _choosing = reserved.choosing.lock().await;
    let folder = target.folder();
    let at = folder.as_ref();
    let free_now = |name: String| async move {
        Ok::<_, CoreError>(!reserved.has(at, &name) && !target.exists(&name).await?)
    };
    // Compared without case: on Windows and macOS disks "A.txt" and "a.txt" are
    // one file, and saving the second would replace the first.
    let mut used: HashSet<String> = files.iter().map(|(name, _)| name.to_lowercase()).collect();
    let mut claimed = HashSet::new();
    let mut named = Vec::with_capacity(files.len());
    for ((name, hash), here) in files.into_iter().zip(&here) {
        if here.is_some() {
            claimed.insert(name.to_lowercase());
            named.push((name, hash));
            continue;
        }
        // A name an earlier file of this receive already has is numbered without asking.
        let repeat = !claimed.insert(name.to_lowercase()) || target.is_folder(&name);
        let keep = !repeat
            && if taken.contains(&name) {
                replace && !reserved.has(at, &name)
            } else {
                free_now(name.clone()).await?
            };
        if keep {
            named.push((name, hash));
            continue;
        }
        let mut n = 1;
        let free = loop {
            let candidate = numbered(&name, n);
            if !used.contains(&candidate.to_lowercase()) && free_now(candidate.clone()).await? {
                break candidate;
            }
            n += 1;
        };
        used.insert(free.to_lowercase());
        claimed.insert(free.to_lowercase());
        named.push((free, hash));
    }
    let names: Vec<String> = named.iter().map(|(n, _)| n.to_lowercase()).collect();
    if let Some(f) = &folder {
        lock(&reserved.names)
            .entry(f.clone())
            .or_default()
            .extend(names.iter().cloned());
    }
    Ok((
        named,
        here,
        Reservation {
            all: reserved,
            folder,
            names,
        },
    ))
}

/// Whether `bytes` hash to `hash`, read off the async threads.
async fn same_bytes(mut bytes: Box<dyn std::io::Read + Send>, hash: Hash) -> bool {
    #[cfg(not(target_family = "wasm"))]
    {
        let hashed = tokio::task::spawn_blocking(move || {
            let mut hasher = blake3::Hasher::new();
            hasher
                .update_reader(&mut bytes)
                .map(|h| Hash::from(h.finalize()))
        });
        matches!(hashed.await, Ok(Ok(h)) if h == hash)
    }
    // The browser can't read back what it saved.
    #[cfg(target_family = "wasm")]
    {
        let _ = (&mut bytes, hash);
        false
    }
}

/// Where `name` lands under `dir`, refusing a path that leaves it.
fn in_folder(dir: &Path, name: &str) -> Result<PathBuf> {
    let rel = safe_relative_path(name)?;
    #[cfg(not(target_family = "wasm"))]
    if super::through_link(dir, &rel) {
        return Err(CoreError::invalid(format!(
            "{} would be saved through a link in the download folder",
            crate::text::quoted(name)
        )));
    }
    Ok(dir.join(rel))
}

#[cfg(not(target_family = "wasm"))]
async fn save_in_folder(
    dir: &Path,
    store: &iroh_blobs::api::Store,
    leases: &super::store::Leases,
    files: Vec<(String, Hash)>,
    here: &[Option<String>],
    key: Option<ContentKey>,
) -> Result<Option<String>> {
    let dir = std::path::absolute(dir).map_err(CoreError::storage)?;
    let mut saved: Vec<PathBuf> = Vec::new();
    // Names this receive writes, which a renamed fallback must not take.
    let names: HashSet<String> = files.iter().map(|(n, _)| n.to_lowercase()).collect();
    let mut kept_aside = Vec::new();
    // Files with the same content share one blob, which the first save moves
    // out of the store: later ones copy that saved file.
    let mut first: std::collections::HashMap<Hash, usize> = std::collections::HashMap::new();
    for (index, (name, hash)) in files.iter().enumerate() {
        if let Some(at) = &here[index] {
            saved.push(at.into());
            continue;
        }
        let target = in_folder(&dir, name)?;
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(CoreError::storage)?;
        }
        // Written beside the target, then renamed over it: a replaced file stays
        // until its new content is whole.
        let part = Part::beside(&target);
        let part = match (key, first.get(hash)) {
            // Sealed: decrypted on the way out, then the ciphertext goes.
            (Some(_), _) => {
                let part = decrypt_to(Pieces::new(store, *hash, key, index), part).await?;
                leases.retire(store, *hash).await;
                part
            }
            (None, Some(&i)) => {
                let from = saved[i].clone();
                blocking(part, move |to| {
                    std::fs::copy(&from, to)
                        .map(drop)
                        .map_err(CoreError::storage)
                })
                .await?
            }
            (None, None) => {
                leases.move_out(store, *hash, part.path()).await?;
                part
            }
        };
        let landed = match std::fs::rename(part.path(), &target) {
            Ok(()) => target,
            // The store's copy is gone, so the download is kept under another
            // name rather than deleted (Windows: the old file is open elsewhere).
            Err(error) => {
                let aside = (1..)
                    .map(|n| numbered(name, n))
                    .find(|c| {
                        !names.contains(&c.to_lowercase())
                            && in_folder(&dir, c).is_ok_and(|p| !p.exists())
                    })
                    .expect("some numbered name is free");
                let at = in_folder(&dir, &aside)?;
                if std::fs::rename(part.path(), &at).is_err() {
                    // Nowhere to put it: keep the part file rather than lose the data.
                    let left = part.keep();
                    return Err(CoreError::storage(format!(
                        "couldn't save {} ({error}); the download is at {}",
                        crate::text::quoted(name),
                        left.display()
                    )));
                }
                kept_aside.push(format!(
                    "{} as {} ({error})",
                    crate::text::quoted(name),
                    crate::text::quoted(&aside)
                ));
                at
            }
        };
        part.keep();
        first.entry(*hash).or_insert(saved.len());
        saved.push(landed);
    }
    if !kept_aside.is_empty() {
        return Err(CoreError::storage(format!(
            "couldn't replace the old file, so saved {}",
            kept_aside.join(", ")
        )));
    }
    // One file: reveal the file itself; several: the folder they went to.
    let shown = match saved.as_slice() {
        [one] => one.clone(),
        _ => dir,
    };
    Ok(Some(shown.to_string_lossy().into_owned()))
}

/// A part file being written, deleted when dropped (a failed write, a
/// cancelled receive) unless [`Part::keep`] says it was renamed into place.
#[cfg(not(target_family = "wasm"))]
struct Part(Option<PathBuf>);

#[cfg(not(target_family = "wasm"))]
impl Part {
    /// A fresh hidden name beside `target`. Its random tag means no name a
    /// peer sends, in this receive or another, and no file already there is it.
    fn beside(target: &Path) -> Self {
        let file = target.file_name().unwrap_or_default().to_string_lossy();
        // Nothing reads the name back, so shorten it: with the tag and suffix
        // a full 255-byte name would pass the file system's limit.
        let mut end = file.len().min(200);
        while !file.is_char_boundary(end) {
            end -= 1;
        }
        let file = &file[..end];
        loop {
            let mut tag = [0u8; 8];
            getrandom::fill(&mut tag).expect("the OS random source is available");
            let tag: String = tag.iter().map(|b| format!("{b:02x}")).collect();
            let path = target.with_file_name(format!(".{file}.{tag}.waft-part"));
            if !path.exists() {
                return Self(Some(path));
            }
        }
    }

    fn path(&self) -> &Path {
        self.0.as_deref().expect("a part is kept only once")
    }

    /// Stops the drop from deleting it; returns where it was.
    fn keep(mut self) -> PathBuf {
        self.0.take().expect("a part is kept only once")
    }
}

#[cfg(not(target_family = "wasm"))]
impl Drop for Part {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Runs a blocking write into `part` off the async threads. The part travels
/// with the work, so a receive cancelled meanwhile deletes it once that ends.
#[cfg(not(target_family = "wasm"))]
async fn blocking(
    part: Part,
    write: impl FnOnce(&Path) -> Result<()> + Send + 'static,
) -> Result<Part> {
    tokio::task::spawn_blocking(move || write(part.path()).map(|()| part))
        .await
        .map_err(CoreError::storage)?
}

/// Copies a stored blob into the open file of `sink`, a piece at a time.
#[cfg(not(target_family = "wasm"))]
async fn copy(pieces: &mut Pieces, sink: &dyn FileSink) -> Result<()> {
    while let Some(piece) = pieces.next().await? {
        sink.write_chunk(piece).await?;
    }
    Ok(())
}

/// Writes a sealed blob's plaintext into `part`, decrypting and writing on a
/// blocking thread; stops early once the receive is cancelled. No `sync_all`,
/// like an unsealed save: it stalled every file of a folder.
#[cfg(not(target_family = "wasm"))]
async fn decrypt_to(mut pieces: Pieces, part: Part) -> Result<Part> {
    use std::io::Write;
    let runtime = tokio::runtime::Handle::current();
    let waiting = Arc::new(());
    let cancelled = Arc::downgrade(&waiting);
    let written = blocking(part, move |path| {
        let mut file = std::fs::File::create(path).map_err(CoreError::storage)?;
        while let Some(piece) = runtime.block_on(pieces.next())? {
            if cancelled.strong_count() == 0 {
                return Err(CoreError::storage("the receive stopped"));
            }
            file.write_all(&piece).map_err(CoreError::storage)?;
        }
        Ok(())
    })
    .await;
    drop(waiting);
    written
}

/// A stored blob read a piece of about [`super::SINK_CHUNK`] at a time,
/// decrypted when the send is sealed.
#[cfg(not(target_family = "wasm"))]
struct Pieces {
    // Not `store.reader`: it reads 1 KiB at a time, about 30 MB/s; whole
    // chunk groups read about 8x faster (as `seal_blob` does).
    items: n0_future::boxed::BoxStream<iroh_blobs::api::blobs::EncodedItem>,
    /// The size the store reports, and the bytes read so far.
    expected: Option<u64>,
    read: u64,
    dec: Option<crate::seal::Decryptor>,
}

#[cfg(not(target_family = "wasm"))]
impl Pieces {
    fn new(
        store: &iroh_blobs::api::Store,
        hash: Hash,
        key: Option<ContentKey>,
        index: usize,
    ) -> Self {
        use n0_future::StreamExt;
        let ranges = iroh_blobs::protocol::ChunkRanges::all();
        Self {
            // Fused: the stream panics if asked again after it ends.
            items: Box::pin(store.export_bao(hash, ranges).stream().fuse()),
            expected: None,
            read: 0,
            dec: key.map(|k| crate::seal::Decryptor::new(&k, index as u32)),
        }
    }

    /// The next piece, `None` at the end. Never empty.
    async fn next(&mut self) -> Result<Option<Vec<u8>>> {
        use iroh_blobs::api::blobs::EncodedItem;
        use n0_future::StreamExt;
        let mut piece = Vec::with_capacity(super::SINK_CHUNK);
        while piece.len() < super::SINK_CHUNK {
            match self.items.next().await {
                Some(EncodedItem::Size(n)) => self.expected = Some(n),
                Some(EncodedItem::Leaf(leaf)) => {
                    self.read += leaf.data.len() as u64;
                    match &mut self.dec {
                        None => piece.extend_from_slice(&leaf.data),
                        Some(dec) => dec.update_into(&leaf.data, &mut piece)?,
                    }
                }
                Some(EncodedItem::Parent(_)) => {}
                Some(EncodedItem::Error(e)) => return Err(CoreError::storage(e)),
                Some(EncodedItem::Done) | None => {
                    if self.expected != Some(self.read) {
                        return Err(CoreError::storage(
                            "a received file is incomplete in the store",
                        ));
                    }
                    if let Some(dec) = self.dec.take() {
                        piece.extend(dec.finish()?);
                    }
                    break;
                }
            }
        }
        Ok((!piece.is_empty()).then_some(piece))
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    use super::*;
    use crate::platform::BoxFuture;

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn a_part_for_the_longest_name_fits_the_file_system() {
        let dir = tempfile::tempdir().unwrap();
        let part = Part::beside(&dir.path().join("é".repeat(127) + "x"));
        let name = part.path().file_name().unwrap().len();
        assert!(name <= 255, "part name is {name} bytes");
        std::fs::write(part.path(), b"x").unwrap();
    }

    /// A host target in memory: the files already there, and what was asked.
    #[derive(Default)]
    struct Memory {
        files: Mutex<BTreeMap<String, Vec<u8>>>,
    }

    impl FileSink for Memory {
        fn exists(&self, path: String) -> BoxFuture<Result<bool>> {
            let there = self.files.lock().unwrap().contains_key(&path);
            Box::pin(async move { Ok(there) })
        }
        fn open(&self, _: String) -> BoxFuture<Result<()>> {
            Box::pin(async { Ok(()) })
        }
        fn write_chunk(&self, _: Vec<u8>) -> BoxFuture<Result<()>> {
            Box::pin(async { Ok(()) })
        }
        fn close(&self) -> BoxFuture<Result<Option<String>>> {
            Box::pin(async { Ok(None) })
        }
        fn abort(&self) -> BoxFuture<Result<()>> {
            Box::pin(async { Ok(()) })
        }
        fn finish(&self) -> BoxFuture<Result<()>> {
            Box::pin(async { Ok(()) })
        }
        fn existing(&self, path: String) -> BoxFuture<Result<Option<crate::Existing>>> {
            let bytes = self.files.lock().unwrap().get(&path).cloned();
            Box::pin(async move {
                Ok(bytes.map(|b| crate::Existing {
                    at: format!("memory/{path}"),
                    len: b.len() as u64,
                    bytes: Box::new(std::io::Cursor::new(b)),
                }))
            })
        }
    }

    /// No size limit on a file already there that may be the same.
    const ALL: Option<u64> = Some(u64::MAX);

    fn target(there: &[&str]) -> Target {
        let memory = Memory::default();
        for name in there {
            memory
                .files
                .lock()
                .unwrap()
                .insert((*name).into(), Vec::new());
        }
        Target::Host {
            sink: Arc::new(memory),
            folder: None,
        }
    }

    fn files(names: &[&str]) -> Vec<(String, Hash)> {
        names
            .iter()
            .map(|n| ((*n).to_owned(), Hash::new(n.as_bytes())))
            .collect()
    }

    /// Runs [`names`] answering `answer`; returns the names and what was asked.
    async fn run(there: &[&str], incoming: &[&str], answer: bool) -> (Vec<String>, Vec<String>) {
        let asked = Mutex::new(Vec::new());
        let reserved = Reservations::default();
        let ask = |taken| {
            *asked.lock().unwrap() = taken;
            async move { Ok(answer) }
        };
        let (named, _, _) = names(&target(there), files(incoming), ALL, ask, &reserved)
            .await
            .unwrap_or_else(|_| panic!("names failed"));
        let hashes: Vec<_> = named.iter().map(|(_, h)| *h).collect();
        assert_eq!(
            hashes,
            files(incoming)
                .into_iter()
                .map(|(_, h)| h)
                .collect::<Vec<_>>()
        );
        let named = named.into_iter().map(|(n, _)| n).collect();
        (named, asked.into_inner().unwrap())
    }

    #[tokio::test]
    async fn nothing_taken_asks_nothing() {
        let reserved = Reservations::default();
        let ask = |_| async { panic!("asked with nothing taken") };
        let (asked, _, _) = names(
            &target(&["other.txt"]),
            files(&["a.txt"]),
            ALL,
            ask,
            &reserved,
        )
        .await
        .unwrap_or_else(|_| panic!("names failed"));
        assert_eq!(asked[0].0, "a.txt");
    }

    #[tokio::test]
    async fn a_taken_name_is_asked_about_once_with_every_taken_name() {
        let (_, asked) = run(&["a.txt", "b.txt"], &["a.txt", "b.txt", "c.txt"], true).await;
        assert_eq!(asked, ["a.txt", "b.txt"]);
    }

    #[tokio::test]
    async fn replace_keeps_every_name() {
        let (named, _) = run(&["a.txt"], &["a.txt", "c.txt"], true).await;
        assert_eq!(named, ["a.txt", "c.txt"]);
    }

    #[tokio::test]
    async fn keep_both_numbers_past_what_is_there_and_what_arrives() {
        // "a (1).txt" is there and "a (2).txt" arrives, so the taken "a.txt" is the third.
        let (named, _) = run(&["a.txt", "a (1).txt"], &["a.txt", "a (2).txt"], false).await;
        assert_eq!(named, ["a (3).txt", "a (2).txt"]);
    }

    #[tokio::test]
    async fn keep_both_inside_a_sent_folder_numbers_the_file_in_its_folder() {
        let (named, asked) = run(&["Trip/a.jpg"], &["Trip/a.jpg", "Trip/sub/b.jpg"], false).await;
        assert_eq!(asked, ["Trip/a.jpg"]);
        assert_eq!(named, ["Trip/a (1).jpg", "Trip/sub/b.jpg"]);
    }

    #[tokio::test]
    async fn names_alike_but_for_case_get_their_own_file() {
        // On a case-blind disk the second would overwrite the first.
        let (named, asked) = run(&[], &["A.txt", "a.txt", "A.txt"], true).await;
        assert!(asked.is_empty());
        assert_eq!(named, ["A.txt", "a (1).txt", "A (2).txt"]);
    }

    #[tokio::test]
    async fn a_file_already_there_byte_for_byte_is_pointed_at_not_asked_about() {
        let dir = tempfile::tempdir().unwrap();
        // "a.txt" holds what arrives; "b.txt" is the same size but other bytes.
        std::fs::write(dir.path().join("a.txt"), b"a.txt").unwrap();
        std::fs::write(dir.path().join("b.txt"), b"other").unwrap();
        let folder = Target::Folder(dir.path().to_owned());
        let asked = Mutex::new(Vec::new());
        let ask = |taken| {
            *asked.lock().unwrap() = taken;
            async { Ok(false) }
        };
        let reserved = Reservations::default();
        let (named, here, _) = names(&folder, files(&["a.txt", "b.txt"]), ALL, ask, &reserved)
            .await
            .unwrap_or_else(|_| panic!("names failed"));
        assert_eq!(*asked.lock().unwrap(), ["b.txt"]);
        let at = dir.path().join("a.txt").to_string_lossy().into_owned();
        assert_eq!(here, [Some(at), None]);
        let named: Vec<_> = named.into_iter().map(|(n, _)| n).collect();
        assert_eq!(named, ["a.txt", "b (1).txt"]);
    }

    #[tokio::test]
    async fn a_file_is_compared_only_when_it_could_be_the_same() {
        let memory = Memory::default();
        memory
            .files
            .lock()
            .unwrap()
            .insert("a.txt".into(), b"a.txt".to_vec());
        let host = Target::Host {
            sink: Arc::new(memory),
            folder: None,
        };
        let reserved = Reservations::default();
        let ask = |_| async { Ok(true) };
        let (_, here, _) = names(&host, files(&["a.txt"]), ALL, ask, &reserved)
            .await
            .unwrap_or_else(|_| panic!("names failed"));
        assert_eq!(here, [Some("memory/a.txt".to_owned())]);
        // Longer than the whole receive, or sealed (no limit): asked as usual.
        for within in [Some(4), None] {
            let ask = |_| async { Ok(true) };
            let (_, here, _) = names(&host, files(&["a.txt"]), within, ask, &reserved)
                .await
                .unwrap_or_else(|_| panic!("names failed"));
            assert_eq!(here, [None]);
        }
    }

    #[tokio::test]
    async fn an_unanswered_question_ends_the_receive() {
        let reserved = Reservations::default();
        let ask = |_| async { Err(super::super::End::Cancelled) };
        let ended = names(&target(&["a.txt"]), files(&["a.txt"]), ALL, ask, &reserved).await;
        assert!(matches!(ended, Err(super::super::End::Cancelled)));
    }

    #[tokio::test]
    async fn a_file_arriving_where_a_folder_stands_is_numbered_even_on_replace() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("Trip")).unwrap();
        let folder = Target::Folder(dir.path().to_owned());
        let reserved = Reservations::default();
        let (named, _, _) = names(
            &folder,
            files(&["Trip"]),
            ALL,
            |_| async { Ok(true) },
            &reserved,
        )
        .await
        .unwrap_or_else(|_| panic!("names failed"));
        assert_eq!(named[0].0, "Trip (1)");
    }

    #[tokio::test]
    async fn a_folder_target_sees_files_on_disk_and_refuses_escapes() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("Trip")).unwrap();
        std::fs::write(dir.path().join("Trip/a.jpg"), b"x").unwrap();
        let folder = Target::Folder(dir.path().to_owned());
        assert!(folder.exists("Trip/a.jpg").await.unwrap());
        assert!(!folder.exists("Trip/b.jpg").await.unwrap());
        assert!(folder.exists("../escape").await.is_err());
    }
}
