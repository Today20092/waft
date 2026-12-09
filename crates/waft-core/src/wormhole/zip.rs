//! Wormhole's directory mode sends a folder as one zip whose size the offer
//! states up front. Waft writes stored (uncompressed) entries, so the size is
//! known before reading a byte, and reads stored or deflated entries through
//! the central directory, as every zip writer fills it in. Written from
//! PKWARE's APPNOTE.TXT.

use std::io;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncSeek, AsyncSeekExt};

use crate::error::{CoreError, Result};

const LOCAL: u32 = 0x0403_4b50;
const DESCRIPTOR: u32 = 0x0807_4b50;
const CENTRAL: u32 = 0x0201_4b50;
const END: u32 = 0x0605_4b50;
/// Sizes and CRC follow the data; names are UTF-8.
const FLAGS: u16 = 0x0808;
/// 1980-01-01, the earliest date a zip can hold: Waft doesn't send dates.
const DATE: u16 = (1 << 5) | 1;
/// The most central directory a received zip may have, like a share's listing.
const MAX_DIRECTORY: u64 = 4 << 20;
const CHUNK: usize = 64 * 1024;

/// A stored zip of known files, written in order: for each entry its
/// [`Self::local_header`], its bytes, its [`Self::descriptor`]; then
/// [`Self::directory`].
pub(super) struct Plan {
    entries: Vec<Entry>,
}

struct Entry {
    name: String,
    size: u32,
    offset: u32,
    crc: u32,
}

impl Plan {
    // shortcut: no zip64, so a folder sent by code stays under 4 GB and 65 535
    // files; add zip64 records if people need more.
    pub(super) fn new(files: Vec<(String, u64)>) -> Result<Self> {
        let too_big = || CoreError::invalid("a folder sent by code must be under 4 GB");
        if files.len() > usize::from(u16::MAX) {
            return Err(CoreError::invalid(
                "a folder sent by code holds at most 65 535 files",
            ));
        }
        let mut entries = Vec::new();
        let mut offset = 0u64;
        for (name, size) in files {
            entries.push(Entry {
                offset: u32::try_from(offset).map_err(|_| too_big())?,
                size: u32::try_from(size).map_err(|_| too_big())?,
                crc: 0,
                name,
            });
            offset += 30 + entries.last().map_or(0, |e| e.name.len() as u64) + size + 16;
        }
        let plan = Self { entries };
        u32::try_from(plan.size()).map_err(|_| too_big())?;
        Ok(plan)
    }

    /// The whole zip's size in bytes.
    pub(super) fn size(&self) -> u64 {
        let names: u64 = self.entries.iter().map(|e| e.name.len() as u64).sum();
        let sizes: u64 = self.entries.iter().map(|e| u64::from(e.size)).sum();
        self.entries.len() as u64 * (30 + 16 + 46) + 2 * names + sizes + 22
    }

    pub(super) fn local_header(&self, i: usize) -> Vec<u8> {
        let e = &self.entries[i];
        let mut out = Vec::new();
        put32(&mut out, LOCAL);
        put16(&mut out, 20); // version needed: 2.0
        put16(&mut out, FLAGS);
        put16(&mut out, 0); // stored
        put16(&mut out, 0); // time
        put16(&mut out, DATE);
        out.extend_from_slice(&[0; 12]); // CRC and sizes: in the descriptor
        put16(&mut out, e.name.len() as u16);
        put16(&mut out, 0); // extra field
        out.extend_from_slice(e.name.as_bytes());
        out
    }

    /// Ends entry `i`, whose bytes had this CRC-32.
    pub(super) fn descriptor(&mut self, i: usize, crc: u32) -> Vec<u8> {
        let e = &mut self.entries[i];
        e.crc = crc;
        let mut out = Vec::new();
        put32(&mut out, DESCRIPTOR);
        put32(&mut out, crc);
        put32(&mut out, e.size);
        put32(&mut out, e.size);
        out
    }

    /// The central directory and its end record.
    pub(super) fn directory(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for e in &self.entries {
            put32(&mut out, CENTRAL);
            put16(&mut out, 20); // made by
            put16(&mut out, 20); // needed
            put16(&mut out, FLAGS);
            put16(&mut out, 0);
            put16(&mut out, 0);
            put16(&mut out, DATE);
            put32(&mut out, e.crc);
            put32(&mut out, e.size);
            put32(&mut out, e.size);
            put16(&mut out, e.name.len() as u16);
            out.extend_from_slice(&[0; 12]); // extra, comment, disk, attributes
            put32(&mut out, e.offset);
            out.extend_from_slice(e.name.as_bytes());
        }
        let start = self
            .entries
            .last()
            .map_or(0, |e| e.offset + 30 + e.name.len() as u32 + e.size + 16);
        let count = self.entries.len() as u16;
        let length = out.len() as u32;
        put32(&mut out, END);
        put32(&mut out, 0); // disks
        put16(&mut out, count);
        put16(&mut out, count);
        put32(&mut out, length);
        put32(&mut out, start);
        put16(&mut out, 0); // comment
        out
    }
}

fn put16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn get16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn get32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// One file in a received zip, as its central directory describes it.
#[derive(Debug)]
pub(super) struct Found {
    pub name: String,
    pub size: u64,
    compressed: u64,
    deflated: bool,
    crc: u32,
    offset: u64,
}

fn damaged() -> CoreError {
    CoreError::invalid("the folder's zip is damaged")
}

/// The files in a zip of `len` bytes (folders inside are skipped).
pub(super) async fn list<R: AsyncRead + AsyncSeek + Unpin>(
    zip: &mut R,
    len: u64,
) -> Result<Vec<Found>> {
    let io = |_: io::Error| damaged();
    // The end record is the last 22 bytes, unless a comment follows it.
    let tail_len = len.min(22 + 0xFFFF);
    let mut tail = vec![0; tail_len as usize];
    zip.seek(io::SeekFrom::Start(len - tail_len))
        .await
        .map_err(io)?;
    zip.read_exact(&mut tail).await.map_err(io)?;
    let end = (0..tail.len().saturating_sub(21))
        .rev()
        .find(|&i| get32(&tail, i) == END)
        .ok_or_else(damaged)?;
    let count = get16(&tail, end + 10);
    let (length, start) = (get32(&tail, end + 12), get32(&tail, end + 16));
    // shortcut: zip64 (folders over 4 GB) is refused; see `Plan::new`.
    if count == u16::MAX || length == u32::MAX || start == u32::MAX {
        return Err(CoreError::invalid(
            "folders over 4 GB can't be received by code yet",
        ));
    }
    if u64::from(length) > MAX_DIRECTORY || u64::from(start) + u64::from(length) > len {
        return Err(damaged());
    }
    let mut dir = vec![0; length as usize];
    zip.seek(io::SeekFrom::Start(start.into()))
        .await
        .map_err(io)?;
    zip.read_exact(&mut dir).await.map_err(io)?;
    let mut found = Vec::new();
    let mut at = 0;
    for _ in 0..count {
        if at + 46 > dir.len() || get32(&dir, at) != CENTRAL {
            return Err(damaged());
        }
        let flags = get16(&dir, at + 8);
        let method = get16(&dir, at + 10);
        let crc = get32(&dir, at + 16);
        let (compressed, size) = (get32(&dir, at + 20), get32(&dir, at + 24));
        let name_len = usize::from(get16(&dir, at + 28));
        let rest = name_len + usize::from(get16(&dir, at + 30)) + usize::from(get16(&dir, at + 32));
        let offset = get32(&dir, at + 42);
        let name = dir.get(at + 46..at + 46 + name_len).ok_or_else(damaged)?;
        let name = String::from_utf8(name.to_vec()).map_err(|_| damaged())?;
        at += 46 + rest;
        if name.ends_with('/') {
            continue;
        }
        if compressed == u32::MAX || size == u32::MAX || offset == u32::MAX {
            return Err(CoreError::invalid(
                "folders over 4 GB can't be received by code yet",
            ));
        }
        if flags & 1 != 0 || !matches!(method, 0 | 8) {
            return Err(CoreError::invalid(
                "the folder's zip uses encryption or compression Waft can't read",
            ));
        }
        found.push(Found {
            name,
            size: size.into(),
            compressed: compressed.into(),
            deflated: method == 8,
            crc,
            offset: offset.into(),
        });
    }
    Ok(found)
}

/// Reads one file's bytes out of the zip, handing them to `out` in chunks,
/// and checks its size and CRC.
pub(super) async fn extract<R: AsyncRead + AsyncSeek + Unpin>(
    zip: &mut R,
    file: &Found,
    out: &tokio::sync::mpsc::Sender<io::Result<bytes::Bytes>>,
) -> Result<()> {
    let io = |_: io::Error| damaged();
    let mut local = [0; 30];
    zip.seek(io::SeekFrom::Start(file.offset))
        .await
        .map_err(io)?;
    zip.read_exact(&mut local).await.map_err(io)?;
    if get32(&local, 0) != LOCAL {
        return Err(damaged());
    }
    let skip = i64::from(get16(&local, 26)) + i64::from(get16(&local, 28));
    zip.seek(io::SeekFrom::Current(skip)).await.map_err(io)?;
    let mut inflate = file.deflated.then(|| flate2::Decompress::new(false));
    let mut crc = crc32fast::Hasher::new();
    let (mut left, mut produced) = (file.compressed, 0u64);
    let mut input = vec![0; CHUNK];
    let mut output = vec![0; CHUNK];
    let mut emit = async |data: &[u8]| -> Result<()> {
        produced += data.len() as u64;
        if produced > file.size {
            return Err(damaged());
        }
        crc.update(data);
        out.send(Ok(bytes::Bytes::copy_from_slice(data)))
            .await
            .map_err(|_| CoreError::invalid("cancelled"))
    };
    while left > 0 {
        let n = (left as usize).min(CHUNK);
        zip.read_exact(&mut input[..n]).await.map_err(io)?;
        left -= n as u64;
        let Some(inflate) = inflate.as_mut() else {
            emit(&input[..n]).await?;
            continue;
        };
        let mut pos = 0;
        loop {
            let before = (inflate.total_in(), inflate.total_out());
            let status = inflate
                .decompress(&input[pos..n], &mut output, flate2::FlushDecompress::None)
                .map_err(|_| damaged())?;
            let used = (inflate.total_in() - before.0) as usize;
            let made = (inflate.total_out() - before.1) as usize;
            pos += used;
            emit(&output[..made]).await?;
            let stuck = used == 0 && made == 0;
            if stuck || status == flate2::Status::StreamEnd || (pos == n && made < output.len()) {
                break;
            }
        }
    }
    drop(emit);
    if produced != file.size || crc.finalize() != file.crc {
        return Err(damaged());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A plan's bytes, written in order, are a zip `list` and `extract` read
    /// back, with the size the plan promised.
    #[tokio::test]
    async fn a_planned_zip_reads_back() {
        let files = [
            ("a.txt", b"hello".to_vec()),
            ("sub/b.bin", vec![7; 100_000]),
        ];
        let mut plan = Plan::new(
            files
                .iter()
                .map(|(n, d)| ((*n).to_owned(), d.len() as u64))
                .collect(),
        )
        .unwrap();
        let mut zip = Vec::new();
        for (i, (_, data)) in files.iter().enumerate() {
            zip.extend(plan.local_header(i));
            zip.extend(data);
            zip.extend(plan.descriptor(i, crc32fast::hash(data)));
        }
        zip.extend(plan.directory());
        assert_eq!(zip.len() as u64, plan.size());
        let mut reader = std::io::Cursor::new(zip.clone());
        let found = list(&mut reader, zip.len() as u64).await.unwrap();
        assert_eq!(found.len(), 2);
        for (f, (name, data)) in found.iter().zip(&files) {
            assert_eq!(f.name, *name);
            let (tx, mut rx) = tokio::sync::mpsc::channel(64);
            extract(&mut reader, f, &tx).await.unwrap();
            drop(tx);
            let mut got = Vec::new();
            while let Some(chunk) = rx.recv().await {
                got.extend_from_slice(&chunk.unwrap());
            }
            assert_eq!(&got, data);
        }
    }

    /// A one-entry deflated zip, as Python's `zipfile` writes it (made here by
    /// hand), with its central directory's `size`, `count` and `offset`
    /// fields set as given.
    fn deflated_zip(data: &[u8], size: u32, count: u16, offset: u32) -> Vec<u8> {
        use std::io::Write;
        let mut deflate =
            flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        deflate.write_all(data).unwrap();
        let packed = deflate.finish().unwrap();
        let name = b"x.txt";
        let mut zip = Vec::new();
        put32(&mut zip, LOCAL);
        for v in [20, 0, 8, 0, DATE] {
            put16(&mut zip, v);
        }
        put32(&mut zip, crc32fast::hash(data));
        put32(&mut zip, packed.len() as u32);
        put32(&mut zip, data.len() as u32);
        put16(&mut zip, name.len() as u16);
        put16(&mut zip, 0);
        zip.extend_from_slice(name);
        zip.extend_from_slice(&packed);
        let start = zip.len() as u32;
        put32(&mut zip, CENTRAL);
        for v in [20, 20, 0, 8, 0, DATE] {
            put16(&mut zip, v);
        }
        put32(&mut zip, crc32fast::hash(data));
        put32(&mut zip, packed.len() as u32);
        put32(&mut zip, size);
        put16(&mut zip, name.len() as u16);
        zip.extend_from_slice(&[0; 12]);
        put32(&mut zip, offset);
        zip.extend_from_slice(name);
        let length = zip.len() as u32 - start;
        put32(&mut zip, END);
        put32(&mut zip, 0);
        put16(&mut zip, count);
        put16(&mut zip, count);
        put32(&mut zip, length);
        put32(&mut zip, start);
        put16(&mut zip, 0);
        zip
    }

    /// Lists `zip` and extracts its first file, collecting the bytes.
    async fn read_back(zip: Vec<u8>) -> Result<Vec<u8>> {
        let mut reader = std::io::Cursor::new(zip.clone());
        let found = list(&mut reader, zip.len() as u64).await?;
        let (tx, mut rx) = tokio::sync::mpsc::channel(64);
        let file = found.first().ok_or_else(damaged)?;
        let extracted = extract(&mut reader, file, &tx).await;
        drop(tx);
        let mut got = Vec::new();
        while let Some(chunk) = rx.recv().await {
            got.extend_from_slice(&chunk.unwrap());
        }
        extracted.map(|()| got)
    }

    #[tokio::test]
    async fn a_deflated_entry_is_inflated() {
        let data = b"wormhole ".repeat(1000);
        let zip = deflated_zip(&data, data.len() as u32, 1, 0);
        assert_eq!(read_back(zip).await.unwrap(), data);
    }

    /// A damaged or hostile zip is an error, never a panic or a runaway read.
    #[tokio::test]
    async fn a_bad_zip_is_refused() {
        let data = b"wormhole ".repeat(1000);
        let good = || deflated_zip(&data, data.len() as u32, 1, 0);
        let end = good().len() - 22;
        let mut directory_cut = good();
        directory_cut.drain(end - 10..end);
        let mut directory_too_long = good();
        let length = get32(&directory_too_long, end + 12);
        directory_too_long[end + 12..end + 16].copy_from_slice(&(length + 100).to_le_bytes());
        let cases = [
            ("truncated directory", directory_cut),
            ("directory past the end", directory_too_long),
            ("no end record", good()[..end].to_vec()),
            ("empty", Vec::new()),
            (
                "offset past the end",
                deflated_zip(&data, data.len() as u32, 1, 1 << 30),
            ),
            (
                "more inflated bytes than declared",
                deflated_zip(&data, 100, 1, 0),
            ),
            (
                "fewer inflated bytes than declared",
                deflated_zip(&data, data.len() as u32 + 1, 1, 0),
            ),
            (
                "more entries than the directory holds",
                deflated_zip(&data, data.len() as u32, 2, 0),
            ),
        ];
        for (case, zip) in cases {
            assert!(read_back(zip).await.is_err(), "{case}");
        }
    }
}
