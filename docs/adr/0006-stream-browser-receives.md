# 0006: Browser receives stream into the sink

Status: accepted (2026-12-01)

## Context

A browser has no disk blob store, so iroh-blobs keeps downloads in memory, and a wasm32 build can't address more than 4 GB. A receive that fetched the whole share into the store and then copied each file out could not take a large file. The ZIP fallback also stopped at 4 GB (no ZIP64).

## Decision

- A `ReceiveSink::Browser` receive never stores file data. After the listing (names and sizes, already in the store), the core makes one get request on the share's root for every file and writes the verified pieces to the page's `FileSink` as they arrive: `open`, `write_chunk` (about 1 MiB), `close` per file, `abort` on failure, `finish` at the end. One request on the root keeps link shares working, because a link only opens requests for its root.
- A picked folder (File System Access) gets each chunk in a writable stream: memory stays flat, whatever the file size.
- A download collects chunks into a Blob, folded every 16 chunks so the browser can keep it on disk, then downloads the single file, or a ZIP with ZIP64 fields where a file, an offset or the archive passes 4 GB. Smaller archives stay plain ZIP so every tool opens them.
- Where the browser has `showSaveFilePicker` (Chromium), the receive is one file, and the accepting click still counts when it opens, the download sink shows the save dialog and streams the file into the picked file, with no Blob copy. A receive of several files goes wholly into one zip; it, an expired click, Firefox and Safari use the Blob route above. A cancelled dialog cancels the receive. (Amended 2026-12-01, ADR 0007; 2026-12-03: several files no longer split between the dialog's file and the zip.)
- A Service Worker stream would save the temporary Blob copy elsewhere too, but it needs a registered worker and its support differs across browsers; not done.

## Consequences

- The conflict question (keep both or replace) is asked before the download starts, not after.
- A browser receive can't resume: nothing is kept.
- Desktop and Android receives still go through the blob store and export to disk.
