# Vendored iroh-blobs

Copied from the crates.io release `iroh-blobs` 0.105.0 (https://github.com/n0-computer/iroh-blobs), licensed MIT OR Apache-2.0 (see `LICENSE-MIT` and `LICENSE-APACHE`). Examples, tests and repo tooling were left out, and their `[[example]]`/`[[test]]` entries removed from `Cargo.toml`.

Waft's patches, each marked `// Waft:` in the source:

- `Blobs::delete` and `Blobs::delete_with_opts` in `src/api/blobs.rs` are public, so the core can drop a store entry right after it moves the received file out, and drop Android descriptor-path entries when a send ends.
- Fewer disk writes and progress messages for large blobs (#422). For a 256 MiB blob:
  - `import_bao_impl` (`src/store/fs.rs`) writes a batch once about 1 MiB of leaves has come, not after every leaf pair: about 256 batches instead of 8,192.
  - `PartialFileStorage::write_batch` (`src/store/fs/bao_file.rs`) joins adjacent writes into one `write_all_at` per run (`Coalesce`), and writes the size to the batch's last slot once. `read_size` reads only the last slot, so the sizes file says the same. Writes fall from 65,534 (32,766 to `.obao4`, 16,384 each to `.data` and `.sizes4`) to about 770.
  - `compute_outboard` (`src/store/fs/import.rs`) builds an outboard of up to 16 MiB (files up to 4 GiB) in memory and writes it to its file at once, instead of 16,383 writes of 64 bytes. It sends `OutboardProgress` once per MiB again (the upstream throttle was commented out): 256 messages instead of 16,384.
  - `get_blob_ranges_impl` (`src/api/remote.rs`) reports progress every 256 KiB and once more at the end: about 1,024 messages instead of 32,767.
- `keep_files` (`src/store/fs/meta.rs`) and `FileTransaction::keep` (`src/store/fs/delete_set.rs`): a file a transaction deletes is kept when a later write in the same transaction uses it again (#590). Before, a sweep just ahead of a second import of the same file deleted the new outboard, and the entry was poisoned until a restart. Upstream's `main` has the same rule (`unreferenced_parts`, n0-computer/iroh-blobs#334), after 0.105.0.
- `ProtectHandle::importing` (`src/store/fs/delete_set.rs`), held by `finish_import_impl` (`src/store/fs.rs`): no delete takes the data or outboard of a hash while an import of it is under way (#590). An import moves its files into place before it writes its entry, and a sweep that committed in between deleted them. Upstream's main closes the same gap by running each delete through the hash's own entity.

Drop this copy once upstream exposes blob deletion and takes the write batching.
