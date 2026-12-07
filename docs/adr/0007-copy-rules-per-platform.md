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
- Before fetching, a receive checks free space on the store's disk and the destination's against what is missing plus 1/256 for the hash tree, and fails early with the sizes.

## Consequences

- Desktop receives peak at about 1x on one volume (2x for a moment across volumes).
- Android receives peak at about 1x and still resume (#234). The unpublished file is the resume state: the core records, per content root and folder, the names chosen, the files saved and the sink's handle on the part in progress (`transfer::kept`). A retry skips the saved files, reopens the part to append and asks the sender only for that file's chunks from the part's length; a sealed file restarts at the 64 KiB chunk holding the part's last byte. Bytes already in a part are trusted, not checked again. A deliberate cancel deletes the part; a part nobody carries on goes after a week. A provider that can't reopen a file to append starts it afresh.
- An Android `/proc/self/fd/N` reference dies with the descriptor or the process; the Outbox imports again on retry. Not yet checked on a device or across document providers.
