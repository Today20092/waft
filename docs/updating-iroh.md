# Updating iroh

Waft follows every iroh minor release. n0 patches only the latest minor, and the public relays
support only the latest release, so an old iroh can lose fixes and relay service.

`.github/workflows/iroh-updates.yml` runs `scripts/iroh-updates.mjs --issue` every Monday. It
opens one issue, "iroh updates available", with a table of the crates that are behind, and
closes it when everything is current. Run `node scripts/iroh-updates.mjs` to see the table now.
Dependabot doesn't cover these crates, because two of them are vendored forks.

## The crates

- `iroh` and the `iroh-*` crates that `waft-core`, `waft-holder` and `waft-web` depend on, from
  crates.io.
- `iroh-blobs`, vendored at `vendor/iroh-blobs` (`vendor/iroh-blobs/WAFT.md` names the patches, each marked `// Waft:`).
- `swarm-discovery`, the mDNS library under `iroh-mdns-address-lookup`, vendored at
  `vendor/swarm-discovery` (`vendor/swarm-discovery/WAFT.md` names the patches; each is marked
  "Changed by Waft" or "Added by Waft" in the source).

Both forks are wired in by `[patch.crates-io]` in the root `Cargo.toml`.

`waft-core` also takes the `peerdrop` library from [PeerDrop's repository](https://github.com/Today20092/peerdrop), pinned to a release tag, and that library depends on iroh too. Both repositories keep one iroh version and the same `vendor/swarm-discovery`: move iroh there first and release it, then move the tag here in the same PR as the iroh update, and copy its `vendor/swarm-discovery` if it changed.

## Recipe

1. Bump the versions in `crates/waft-core/Cargo.toml` (`iroh-blobs` appears twice: native and
   wasm). Check that each new release still accepts the iroh version you use.
2. Re-vendor a fork whose upstream released:
   - Download the crates.io release:
     `curl -sSL https://static.crates.io/crates/<name>/<name>-<version>.crate | tar xz`.
   - Replace everything in `vendor/<name>` except `WAFT.md` with the release's `src`, `Cargo.toml`,
     `build.rs` (if any), `README.md`, `CHANGELOG.md`, licence files and `docs`. Leave out
     examples, tests, `Cargo.lock`, `Cargo.toml.orig` and repo tooling (`.github`, `Makefile.toml`,
     `deny.toml`, `cliff.toml`, `proptest-regressions`), and delete their `[[example]]` and
     `[[test]]` entries from `Cargo.toml`.
   - Carry the patch forward. First check whether upstream fixed it; if so, delete the fork and
     its `[patch.crates-io]` entry instead. Otherwise apply it again and update the version line
     in `WAFT.md`.
3. Update the lockfile for the iroh family only:
   `CARGO_RESOLVER_INCOMPATIBLE_RUST_VERSIONS=allow cargo update -p iroh -p iroh-blobs -p iroh-mdns-address-lookup …`
   (name each crate that changed, plus `irpc`, `noq*` and `n0-*` when they move with iroh). The
   variable stops Cargo's MSRV-aware resolver from re-picking unrelated packages, such as
   `windows-sys`, in the lockfile.
4. Read each changelog for `[breaking]` entries and behaviour changes, fix the call sites (mostly
   `crates/waft-core/src/net.rs` and `transfer/carrier/iroh.rs`), and list behaviour changes in
   the PR body.
5. Run the checks:
   - `cargo test -p waft-core`, `cargo test -p waft-holder`, `cargo test -p waft`
   - `cargo clippy --workspace --all-targets -- -D warnings`, and the wasm clippy from `AGENTS.md`
   - `cargo deny check advisories licenses`, `cargo fmt --all --check`, `pnpm check:changed`
   - `pnpm bench counts` (connections and messages must not grow), and `pnpm bench net` to compare
     speed. Accept size growth with `--accept "<reason>"` only when it is the upgrade's cost.
