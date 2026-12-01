# 0007: How many copies a transfer makes, per platform

Status: accepted (2026-12-01)

## Context

A file passes through the iroh-blobs store on both ends. Copying it into the store and back out doubled (Android receive: tripled) the disk a transfer needed, and the browser held a sent file twice in memory.

## Decision

| Platform | Send                                                                                                                                                                          | Receive                                                                                                                                                                                                                                 |
| -------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Desktop  | Referenced in place (`ImportMode::TryReference`); the store writes only the hash tree.                                                                                        | Downloaded into the store, then moved out (`ExportMode::TryReference`, a rename). Any failed move, such as Windows' cross-volume error 17 that iroh-blobs doesn't catch, is retried as a copy, after which the store's copy is deleted. |
| Android  | A content URI's descriptor is referenced as `/proc/self/fd/N` while the send's content lives, when it is a regular file; otherwise (a pipe, a failed import) it is copied in. | Streamed from the store straight into a pending MediaStore entry or a `name.part` document, then published or renamed; deleted on failure. No `received/` staging.                                                                      |
| Browser  | `File.stream()` chunks go into the memory store once; files over 1.5 GB are refused (wasm memory).                                                                            | ADR 0006: streamed to a picked folder or a save-dialog file, else a Blob download.                                                                                                                                                      |

- A referenced file that changes during a send no longer matches its hash: the send fails with "… changed while it was being sent; send it again", and the Outbox imports it again.
- Before fetching, a receive checks free space on the store's disk and the destination's against what is missing plus 1/256 for the hash tree, and fails early with the sizes.

## Consequences

- Desktop receives peak at about 1x on one volume (2x for a moment across volumes).
- Android receives still peak at 2x (store plus destination) until the store's copy is dropped; a true 1x would mean writing verified chunks straight to the descriptor and losing resume.
- An Android `/proc/self/fd/N` reference dies with the descriptor or the process; the Outbox imports again on retry. Not yet checked on a device or across document providers.
