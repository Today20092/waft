# Vendored iroh-blobs

Copied from the crates.io release `iroh-blobs` 0.104.1 (https://github.com/n0-computer/iroh-blobs), licensed MIT OR Apache-2.0 (see `LICENSE-MIT` and `LICENSE-APACHE`). Examples, tests and repo tooling were left out, and their `[[example]]`/`[[test]]` entries removed from `Cargo.toml`.

Waft's only patch: `Blobs::delete` and `Blobs::delete_with_opts` in `src/api/blobs.rs` are public, so the core can drop a store entry right after it moves the received file out, and drop Android descriptor-path entries when a send ends.

Drop this copy once upstream exposes blob deletion.
