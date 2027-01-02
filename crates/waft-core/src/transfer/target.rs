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

use super::carrier::{End, Ended, cancelled};
use super::numbered;
use crate::error::{CoreError, Result};
use crate::platform::{FileSink, lock};
use crate::seal::ContentKey;
use crate::text::safe_relative_path;

/// A save that failed, and the files it had already put in place.
#[derive(Debug)]
pub(crate) struct Unsaved {
    pub error: CoreError,
    /// Their places in the list given to [`Target::save`].
    pub saved: Vec<usize>,
}

impl From<CoreError> for Unsaved {
    fn from(error: CoreError) -> Self {
        Self {
            error,
            saved: Vec::new(),
        }
    }
}

/// Which files of one receive are in place for good, and the point after
/// which a cancel comes too late (#587): a file counts once its final name is
/// on it, and once the last one does, the receive finishes whatever is asked.
#[derive(Default)]
pub(crate) struct Landed {
    /// How many files must land; unknown until the names are settled.
    expected: std::sync::OnceLock<usize>,
    /// Places in the receive's list of files.
    files: std::sync::Mutex<Vec<usize>>,
    /// Held while a host puts a file in place, which can't be cut short.
    publishing: tokio::sync::Mutex<()>,
}

impl Landed {
    pub(crate) fn expect(&self, files: usize) {
        let _ = self.expected.set(files);
    }

    pub(crate) fn add(&self, file: usize) {
        lock(&self.files).push(file);
    }

    pub(crate) fn files(&self) -> Vec<usize> {
        lock(&self.files).clone()
    }

    /// Every file is in place: only tidying up is left.
    pub(crate) fn whole(&self) -> bool {
        (self.expected.get()).is_some_and(|expected| lock(&self.files).len() >= *expected)
    }

    /// Hold it from the last look at a name until [`Self::add`].
    pub(crate) async fn publishing(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.publishing.lock().await
    }

    /// Runs `work` until `cancel` fires, but never stops it halfway through
    /// putting a file in place, nor once every file is.
    pub(super) async fn until_cancelled(
        &self,
        mut cancel: tokio::sync::watch::Receiver<bool>,
        work: impl Future<Output = Ended>,
    ) -> Ended {
        let stop = async {
            cancelled(&mut cancel).await;
            let _published = self.publishing.lock().await;
            if self.whole() {
                std::future::pending::<()>().await;
            }
        };
        tokio::select! {
            ended = work => ended,
            () = stop => Err(End::Cancelled),
        }
    }
}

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
    /// What stands at `name` (relative, `/`-separated) now.
    async fn look(&self, name: &str, folders: &Folders) -> Result<There> {
        match self {
            Self::Folder(dir) => Ok(in_folder(dir, name, folders)?.1),
            Self::Host { sink, .. } => Ok(match sink.exists(name.to_owned()).await? {
                true => There::File,
                false => There::Nothing,
            }),
        }
    }

    /// Where the file at `name` is when it already holds exactly `hash`'s
    /// bytes, `max` at most; `None` when it differs or can't be read back.
    async fn same(&self, name: &str, hash: Hash, max: u64) -> Option<String> {
        let existing = match self {
            Self::Folder(dir) => {
                let (path, _) = in_folder(dir, name, &Folders::default()).ok()?;
                let file = std::fs::File::open(&path).ok()?;
                crate::platform::Existing {
                    at: path.to_string_lossy().into_owned(),
                    len: file.metadata().ok()?.len(),
                    modified: None,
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
        same_bytes(existing.bytes, hash, None)
            .await
            .then_some(existing.at)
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

    /// Writes stored files under the names [`names`] chose, replacing a file
    /// there only where the user said to ([`Reservation::settle`]). Returns
    /// what to show: the file when there is one, else the folder. A file that
    /// can't be saved doesn't stop the others.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) async fn save(
        &self,
        blobs: &crate::blobs::Blobs,
        files: Vec<(String, Hash)>,
        here: &[Option<String>],
        key: Option<ContentKey>,
        reserved: &Reservation<'_>,
        landed: &Landed,
    ) -> Result<Option<String>, Unsaved> {
        let store = blobs.inbox();
        landed.expect(files.len());
        for (index, _) in here.iter().enumerate().filter(|(_, at)| at.is_some()) {
            landed.add(index);
        }
        match self {
            Self::Folder(dir) => {
                save_in_folder(dir, blobs, files, here, key, reserved, landed).await
            }
            Self::Host { sink, folder } => {
                let mut saved = Vec::new();
                let mut failed = None;
                let mut done = Vec::new();
                for (index, (name, hash)) in files.into_iter().enumerate() {
                    if let Some(at) = &here[index] {
                        saved.push(Some(at.clone()));
                        done.push(index);
                        continue;
                    }
                    let write = async {
                        sink.open(name.clone()).await?;
                        let mut pieces = Pieces::new(store, hash, key, index);
                        copy(&mut pieces, &**sink).await?;
                        let _publishing = landed.publishing().await;
                        let free = reserved.settle(self, &name).await?;
                        if free != name {
                            sink.rename(free).await?;
                        }
                        let at = match reserved.replaces(&name) {
                            true => sink.close().await?,
                            false => sink.close_new().await?,
                        };
                        landed.add(index);
                        Ok(at)
                    };
                    let written = write.await;
                    match written {
                        Ok(at) => {
                            saved.push(at);
                            done.push(index);
                        }
                        // An unfinished file is dropped, never left looking complete.
                        Err(e) => {
                            let _ = sink.abort().await;
                            failed.get_or_insert(e);
                        }
                    }
                }
                if let Some(error) = failed {
                    return Err(Unsaved { error, saved: done });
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
        _: &crate::blobs::Blobs,
        _: Vec<(String, Hash)>,
        _: &[Option<String>],
        _: Option<ContentKey>,
        _: &Reservation<'_>,
        _: &Landed,
    ) -> Result<Option<String>, Unsaved> {
        Err(CoreError::unimplemented("saving a stored receive in the browser").into())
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

    /// Reserves `names` in `folder`; those in `replace` may be written over.
    pub(crate) fn hold(
        &self,
        folder: Option<String>,
        names: impl IntoIterator<Item = String>,
        replace: HashSet<String>,
    ) -> Reservation<'_> {
        let names: Vec<String> = names.into_iter().map(|n| n.to_lowercase()).collect();
        if let Some(f) = &folder {
            lock(&self.names)
                .entry(f.clone())
                .or_default()
                .extend(names.iter().cloned());
        }
        Reservation {
            all: self,
            folder,
            names: names.into(),
            replace,
            folders: Folders::default(),
        }
    }
}

/// One receive's chosen names, reserved until it is dropped (saved or failed).
pub(crate) struct Reservation<'a> {
    all: &'a Reservations,
    folder: Option<String>,
    names: std::sync::Mutex<Vec<String>>,
    /// The names whose files the user said to replace.
    replace: HashSet<String>,
    folders: Folders,
}

impl Reservation<'_> {
    /// The name the file chosen as `name` is published under, now that it is
    /// whole: `name`, unless something took it meanwhile that nobody agreed to
    /// replace; then the next free one.
    // shortcut: looked at just before the rename, not in one step with it,
    // which no portable call does on every file system people save to.
    pub(crate) async fn settle(&self, target: &Target, name: &str) -> Result<String> {
        // A host without a folder (the page) puts files nowhere they can clash.
        if self.folder.is_none()
            || self.replaces(name)
            || target.look(name, &self.folders).await? == There::Nothing
        {
            return Ok(name.to_owned());
        }
        self.next_free(target, name).await
    }

    /// Whether the user said to replace the file at `name`.
    pub(crate) fn replaces(&self, name: &str) -> bool {
        self.replace.contains(name)
    }

    /// The first "name (n).ext" free in `target`, reserved with the rest.
    async fn next_free(&self, target: &Target, name: &str) -> Result<String> {
        let _choosing = self.all.choosing.lock().await;
        // Bounded: if this many names are all taken, something else is wrong.
        for n in 1..10_000 {
            let free = numbered(name, n);
            if self.all.has(self.folder.as_ref(), &free)
                || target.look(&free, &self.folders).await? != There::Nothing
            {
                continue;
            }
            if let Some(f) = &self.folder {
                let mut all = lock(&self.all.names);
                all.entry(f.clone())
                    .or_default()
                    .insert(free.to_lowercase());
                lock(&self.names).push(free.to_lowercase());
            }
            return Ok(free);
        }
        Err(CoreError::storage("no free name in the folder"))
    }
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        let Some(folder) = &self.folder else { return };
        let mut all = lock(&self.all.names);
        if let Some(set) = all.get_mut(folder) {
            for name in lock(&self.names).iter() {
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
pub(super) async fn names<'r, Ask, Asked>(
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
    // Each folder on the way is checked for links once, not once per file.
    let folders = Folders::default();
    let folders = &folders;
    let mut taken = Vec::new();
    let mut here = vec![None; files.len()];
    for (index, (name, hash)) in files.iter().enumerate() {
        if target.look(name, folders).await? == There::Nothing {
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
    let taken: HashSet<String> = taken.into_iter().collect();
    let _choosing = reserved.choosing.lock().await;
    let folder = target.folder();
    let at = folder.as_ref();
    let free_now = |name: String| async move {
        Ok::<_, CoreError>(
            !reserved.has(at, &name) && target.look(&name, folders).await? == There::Nothing,
        )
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
        // A name an earlier file of this receive already has is numbered without
        // asking; so is one a folder stands at, which no file can replace.
        // shortcut: a *file* where an incoming folder goes ("Trip" vs "Trip/a.jpg")
        // still fails at save; number the folder too if that comes up.
        let first = claimed.insert(name.to_lowercase());
        let there = match first {
            true => target.look(&name, folders).await?,
            false => There::Nothing,
        };
        let keep = first
            && there != There::Folder
            && !reserved.has(at, &name)
            && if taken.contains(&name) {
                replace
            } else {
                there == There::Nothing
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
    let replace = if replace { taken } else { HashSet::new() };
    let held = reserved.hold(folder, named.iter().map(|(n, _)| n.clone()), replace);
    Ok((named, here, held))
}

/// Whether `bytes` hash to `hash`, read off the async threads. With the key
/// of a sealed send and the file's place in it, whether they are what `hash`'s
/// sealed bytes decrypt to.
pub(super) async fn same_bytes(
    mut bytes: Box<dyn std::io::Read + Send>,
    hash: Hash,
    sealed: Option<(ContentKey, u32)>,
) -> bool {
    #[cfg(not(target_family = "wasm"))]
    {
        let hashed = tokio::task::spawn_blocking(move || {
            let mut hasher = blake3::Hasher::new();
            let Some((key, index)) = sealed else {
                return (hasher.update_reader(&mut bytes)).map(|h| Hash::from(h.finalize()));
            };
            let mut enc = crate::seal::Encryptor::new(&key, index);
            let mut plain = vec![0; super::SINK_CHUNK];
            loop {
                match bytes.read(&mut plain)? {
                    0 => break,
                    n => hasher.update(&enc.update(&plain[..n])),
                };
            }
            hasher.update(&enc.finish());
            Ok::<_, std::io::Error>(Hash::from(hasher.finalize()))
        });
        matches!(hashed.await, Ok(Ok(h)) if h == hash)
    }
    // The browser can't read back what it saved.
    #[cfg(target_family = "wasm")]
    {
        let _ = (&mut bytes, hash, sealed);
        false
    }
}

/// What stands at a path in a download folder.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum There {
    Nothing,
    File,
    Folder,
}

/// Folders under a download folder already seen to be folders, not links:
/// each later file under them looks at its own name only (#413).
#[derive(Default)]
struct Folders(std::sync::Mutex<HashSet<PathBuf>>);

/// Where `name` lands under `dir` and what stands there now, refusing a path
/// that leaves `dir` or passes through a symbolic link or junction, which
/// could send a received file somewhere outside the download folder.
fn in_folder(dir: &Path, name: &str, folders: &Folders) -> Result<(PathBuf, There)> {
    let rel = safe_relative_path(name)?;
    let full = dir.join(&rel);
    let mut path = dir.to_path_buf();
    for part in rel.components() {
        path.push(part);
        if lock(&folders.0).contains(&path) {
            continue;
        }
        let there = match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(CoreError::invalid(format!(
                    "{} would be saved through a link in the download folder",
                    crate::text::quoted(name)
                )));
            }
            Ok(meta) if meta.is_dir() => {
                lock(&folders.0).insert(path.clone());
                There::Folder
            }
            Ok(_) => There::File,
            // Nothing below a missing folder exists either.
            Err(_) => return Ok((full, There::Nothing)),
        };
        if path == full {
            return Ok((full, there));
        }
    }
    // The last part was a folder seen before.
    Ok((full, There::Folder))
}

/// Folder saves at once: one at a time, each small file waited on the
/// disk (and on Windows its scanner) in turn (#413).
#[cfg(not(target_family = "wasm"))]
const SAVES: usize = 8;

#[cfg(not(target_family = "wasm"))]
async fn save_in_folder(
    dir: &Path,
    blobs: &crate::blobs::Blobs,
    files: Vec<(String, Hash)>,
    here: &[Option<String>],
    key: Option<ContentKey>,
    reserved: &Reservation<'_>,
    landed: &Landed,
) -> Result<Option<String>, Unsaved> {
    use n0_future::{BufferedStreamExt, StreamExt};
    let dir = std::path::absolute(dir).map_err(CoreError::storage)?;
    let mut saved: Vec<Option<PathBuf>> = here.iter().map(|h| h.as_ref().map(Into::into)).collect();
    // Moved-out entries go in one delete once the save ends, however it ends.
    let retiring = blobs.retiring();
    let save = Save {
        dir: &dir,
        target: Target::Folder(dir.clone()),
        store: blobs.inbox(),
        key,
        retiring: &retiring,
        reserved,
        landed,
        folders: Folders::default(),
        aside: std::sync::Mutex::default(),
    };
    // Files with the same content share one blob, which the first save moves
    // out of the store: later ones copy that saved file once it is there.
    let mut first: HashMap<Hash, usize> = HashMap::new();
    let (mut firsts, mut copies) = (Vec::new(), Vec::new());
    for (index, (name, hash)) in files.iter().enumerate() {
        if saved[index].is_some() {
            continue;
        }
        let (target, _) = in_folder(&dir, name, &save.folders)?;
        match first.get(hash) {
            Some(&from) if key.is_none() => copies.push((index, target, Some(from))),
            _ => {
                first.insert(*hash, index);
                firsts.push((index, target, None));
            }
        }
    }
    // Every folder is made before the saves start, each once.
    let mut made = HashSet::new();
    for (_, target, _) in firsts.iter().chain(&copies) {
        if let Some(parent) = target.parent()
            && made.insert(parent.to_owned())
        {
            std::fs::create_dir_all(parent).map_err(CoreError::storage)?;
        }
    }
    let mut failed = None;
    for batch in [firsts, copies] {
        let saves = batch.into_iter().map(|(index, target, from)| {
            let from: Option<PathBuf> = from.and_then(|i| saved[i].clone());
            let (name, hash) = &files[index];
            let save = &save;
            async move { (index, save.one(index, name, *hash, target, from).await) }
        });
        let mut saves = n0_future::stream::iter(saves).buffered_unordered(SAVES);
        let mut landed = Vec::new();
        while let Some(done) = saves.next().await {
            landed.push(done);
        }
        drop(saves);
        for (index, at) in landed {
            match at {
                Ok(at) => saved[index] = Some(at),
                Err(e) => {
                    failed.get_or_insert(e);
                }
            }
        }
    }
    let kept_aside = std::mem::take(&mut *lock(&save.aside));
    drop(save);
    retiring.finish().await;
    let aside = (!kept_aside.is_empty()).then(|| {
        CoreError::storage(format!(
            "couldn't replace the old file, so saved {}",
            kept_aside.join(", ")
        ))
    });
    if let Some(error) = failed.or(aside) {
        let saved = (saved.iter().enumerate())
            .filter_map(|(index, at)| at.is_some().then_some(index))
            .collect();
        return Err(Unsaved { error, saved });
    }
    // One file: reveal the file itself; several: the folder they went to.
    let saved: Vec<PathBuf> = saved.into_iter().flatten().collect();
    let shown = match saved.as_slice() {
        [one] => one.clone(),
        _ => dir,
    };
    Ok(Some(shown.to_string_lossy().into_owned()))
}

/// One folder save's shared state, which each file's save reads.
#[cfg(not(target_family = "wasm"))]
struct Save<'a> {
    dir: &'a Path,
    /// `dir` again, to look names up in.
    target: Target,
    store: &'a iroh_blobs::api::Store,
    key: Option<ContentKey>,
    retiring: &'a crate::blobs::Retiring,
    reserved: &'a Reservation<'a>,
    landed: &'a Landed,
    folders: Folders,
    /// Files kept under another name.
    aside: std::sync::Mutex<Vec<String>>,
}

#[cfg(not(target_family = "wasm"))]
impl Save<'_> {
    /// Where `name` lands in the folder.
    fn at(&self, name: &str) -> Result<PathBuf> {
        Ok(in_folder(self.dir, name, &self.folders)?.0)
    }

    /// Saves file `index` at `target`, copying `from` (the same content saved
    /// already) when given; returns where it landed.
    async fn one(
        &self,
        index: usize,
        name: &str,
        hash: Hash,
        target: PathBuf,
        from: Option<PathBuf>,
    ) -> Result<PathBuf> {
        let store = self.store;
        // Written beside the target, then renamed over it: a replaced file stays
        // until its new content is whole.
        let part = Part::beside(&target);
        let part = match (self.key, from) {
            // Sealed: decrypted on the way out, then the ciphertext goes.
            (Some(_), _) => {
                let part = decrypt_to(Pieces::new(store, hash, self.key, index), part).await?;
                self.retiring.add(hash);
                part
            }
            (None, Some(from)) => {
                blocking(part, move |to| {
                    std::fs::copy(&from, to)
                        .map(drop)
                        .map_err(CoreError::storage)
                })
                .await?
            }
            (None, None) => {
                self.retiring.move_out(hash, part.path()).await?;
                part
            }
        };
        let settled = self.reserved.settle(&self.target, name).await;
        let renamed = settled.and_then(|name| self.at(&name)).and_then(|target| {
            std::fs::rename(part.path(), &target).map_err(CoreError::storage)?;
            Ok(target)
        });
        let error = match renamed {
            // No await since the rename: a cancel sees both or neither.
            Ok(target) => {
                part.keep();
                self.landed.add(index);
                return Ok(target);
            }
            Err(error) => error,
        };
        // The store's copy is gone, so the download is kept under another
        // name rather than deleted (Windows: the old file is open elsewhere).
        let free = self.reserved.next_free(&self.target, name).await;
        let free = free.and_then(|free| Ok((self.at(&free)?, free)));
        let Ok((at, free)) = free else {
            let left = part.keep();
            return Err(CoreError::storage(format!(
                "couldn't save {} ({error}); the download is at {}",
                crate::text::quoted(name),
                left.display()
            )));
        };
        if std::fs::rename(part.path(), &at).is_err() {
            // Nowhere to put it: keep the part file rather than lose the data.
            let left = part.keep();
            return Err(CoreError::storage(format!(
                "couldn't save {} ({error}); the download is at {}",
                crate::text::quoted(name),
                left.display()
            )));
        }
        part.keep();
        self.landed.add(index);
        lock(&self.aside).push(format!(
            "{} as {} ({error})",
            crate::text::quoted(name),
            crate::text::quoted(&free)
        ));
        Ok(at)
    }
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

/// Deletes part files a crash left in `dir` and its folders one level down,
/// where receives put them, once untouched for `age`: no receive still
/// writing one goes that long without a write.
// shortcut: deeper folders aren't walked, to keep the start cheap in a big
// Downloads; walk them if leftovers there are reported.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn sweep_parts(dir: &Path, age: std::time::Duration) {
    let stale = |path: &Path| {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        name.starts_with('.')
            && name.ends_with(".waft-part")
            && std::fs::metadata(path)
                .and_then(|m| m.modified())
                .is_ok_and(|at| at.elapsed().is_ok_and(|e| e >= age))
    };
    let entries = |dir: &Path| {
        std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok())
            .collect::<Vec<_>>()
    };
    for entry in entries(dir) {
        let path = entry.path();
        let inner = match entry.file_type() {
            Ok(t) if t.is_dir() => entries(&path),
            _ => Vec::new(),
        };
        for path in inner.iter().map(|e| e.path()).chain([path]) {
            if stale(&path) {
                let _ = std::fs::remove_file(&path);
            }
        }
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

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn old_part_files_are_swept_and_others_kept() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("Trip");
        std::fs::create_dir(&sub).unwrap();
        let left = [
            dir.path().join(".a.jpg.0011223344556677.waft-part"),
            sub.join(".b.jpg.8899aabbccddeeff.waft-part"),
        ];
        let kept = [dir.path().join("a.jpg"), dir.path().join("x.waft-part")];
        for path in left.iter().chain(&kept) {
            std::fs::write(path, b"x").unwrap();
        }
        // Young parts may belong to a receive still writing them.
        sweep_parts(dir.path(), std::time::Duration::from_secs(3600));
        assert!(left.iter().all(|p| p.exists()));
        sweep_parts(dir.path(), std::time::Duration::ZERO);
        assert!(left.iter().all(|p| !p.exists()));
        assert!(kept.iter().all(|p| p.exists()));
    }

    #[cfg(unix)]
    #[test]
    fn saves_do_not_follow_links() {
        let outside = tempfile::tempdir().unwrap();
        let downloads = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), downloads.path().join("docs")).unwrap();
        let folders = Folders::default();
        assert!(in_folder(downloads.path(), "docs/a.txt", &folders).is_err());
        assert!(in_folder(downloads.path(), "docs", &folders).is_err());
        let (_, there) = in_folder(downloads.path(), "other/a.txt", &folders).unwrap();
        assert_eq!(there, There::Nothing);
    }

    /// An NTFS junction, which needs no admin rights to make, is a link too:
    /// `is_symlink` counts every name-surrogate reparse point (#483).
    #[cfg(windows)]
    #[test]
    fn saves_do_not_follow_junctions() {
        let outside = tempfile::tempdir().unwrap();
        let downloads = tempfile::tempdir().unwrap();
        let link = downloads.path().join("docs");
        let made = std::process::Command::new("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(&link)
            .arg(outside.path())
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        let folders = Folders::default();
        assert!(in_folder(downloads.path(), "docs/a.txt", &folders).is_err());
        assert!(in_folder(downloads.path(), "docs", &folders).is_err());
    }

    #[test]
    fn a_look_sees_files_and_folders_and_checks_each_folder_once() {
        let downloads = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(downloads.path().join("Trip/day 1")).unwrap();
        std::fs::write(downloads.path().join("Trip/day 1/a.jpg"), b"a").unwrap();
        let folders = Folders::default();
        let look = |name| in_folder(downloads.path(), name, &folders).unwrap().1;
        assert_eq!(look("Trip/day 1/a.jpg"), There::File);
        assert_eq!(look("Trip/day 1/b.jpg"), There::Nothing);
        assert_eq!(look("Trip/day 1"), There::Folder);
        assert_eq!(look("Trip/night/c.jpg"), There::Nothing);
        assert_eq!(lock(&folders.0).len(), 2, "Trip and Trip/day 1");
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
                    modified: None,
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
        let folders = Folders::default();
        let look = |name| folder.look(name, &folders);
        assert_eq!(look("Trip/a.jpg").await.unwrap(), There::File);
        assert_eq!(look("Trip/b.jpg").await.unwrap(), There::Nothing);
        assert!(look("../escape").await.is_err());
    }
}
