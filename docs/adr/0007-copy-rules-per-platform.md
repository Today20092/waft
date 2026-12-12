# 0007: How many copies a transfer makes, per platform

Status: accepted (2026-12-01)

## Context

A file passes through the iroh-blobs store on both ends. Copying it into the store and back out doubled (Android receive: tripled) the disk a transfer needed, and the browser held a sent file twice in memory.

## Decision

| Platform | Send                                                                                                                                                                          | Receive                                                                                                                                                                                                                                                    |
| -------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Desktop  | Referenced in place (`ImportMode::TryReference`); the store writes only the hash tree.                                                                                        | Downloaded into the store, then moved out (`ExportMode::TryReference`, a rename). Any failed move, such as Windows' cross-volume error 17 that iroh-blobs doesn't catch, is retried as a copy, after which the store's copy is deleted.                    |
| Android  | A content URI's descriptor is referenced as `/proc/self/fd/N` while the send's content lives, when it is a regular file; otherwise (a pipe, a failed import) it is copied in. | Streamed from the network straight into a pending MediaStore entry or a `name.part` document, then published or renamed; the store holds no file data. A cut-off file stays unpublished and a later receive of the same content appends to it (see below). |
| Browser  | `File.stream()` chunks go into the memory store once; files over 1.5 GB are refused (wasm memory).                                                                            | ADR 0006: streamed to a picked folder or a save-dialog file, else a Blob download.                                                                                                                                                                         |

- A referenced file that changes during a send no longer matches its hash: the send fails with "… changed while it was being sent; send it again", and the Outbox imports it again.
- Before fetching, a receive checks free space and fails early with the sizes (#594). The store's disk needs what is still missing plus 1/256 for the hash tree. The folder's disk needs nothing more when the save is a rename, and the whole size when it is another disk or the send is sealed (decrypting writes a second copy). A streamed receive needs only what is missing, on the folder's disk. Receives under way hold their room until they end, less what has landed, so two that fit alone but not together don't both start. Unknown free space (a content URI) doesn't refuse a receive; a write that then fails ends it with a storage error and nothing published.
- A name is looked up again just before a file is published. A file that took the name meanwhile stays, and the received one is numbered, unless the user said to replace it.

## Consequences

- Desktop receives peak at about 1x on one volume (2x for a moment across volumes).
- Android receives peak at about 1x and still resume (#234). The unpublished file is the resume state: the core records, per content root and folder, the names chosen, the files saved and the sink's handle on the part in progress (`transfer::kept`). A retry skips the saved files, reopens the part to append and asks the sender only for that file's chunks from the part's length; a sealed file restarts at the 64 KiB chunk holding the part's last byte. A resumed file is read back whole before it is published and compared with the hash the sender offered, as the bytes already in the part weren't checked again; one that differs is deleted and fetched once more from the start, and the same goes for a partial download in the store (#590). A deliberate cancel deletes the part; a part nobody carries on goes after a week, and only the newest 32 are kept (the same for partial downloads in the store). A provider that can't reopen a file to append starts it afresh.
- An Android `/proc/self/fd/N` reference dies with the descriptor or the process; the Outbox imports again on retry. Not yet checked on a device or across document providers.
