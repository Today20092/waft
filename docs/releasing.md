# Releasing

Cutting a release is the owner's call. Read this before you change the version, the release workflow or the desktop updater.

## Version

`package.json` holds the version. `tauri.conf.json` reads it; `Cargo.toml` and `Cargo.lock` hold copies. Change it only with `node scripts/release.mjs set <version>`; `pnpm test` fails when they drift. Versions start at 0.8.0 and look like `X.Y.Z` or `X.Y.Z-rc.N`. There is no nightly channel.

## Cut a release

1. Merge a PR that runs `node scripts/release.mjs set <version>`. `main` requires CI and the workflow can't push a bump commit, so it stops early if `main` isn't at the version.
2. Run Actions → **Cut release** on `main` with the version, without `v`: `gh workflow run release.yml -f version=0.8.0-rc.1`. Add `-f dry_run=true` to build without pushing or releasing. The workflow:
   - builds the Windows installers (NSIS and MSI; NSIS only for a pre-release, because MSI takes numeric versions), the Android APK and AAB, and the macOS and Linux packages (`package.yml`, which CI runs too: a universal .dmg, an AppImage and a .deb, each launched by `scripts/smoke-*.sh`);
   - tags the commit it built as `v<version>` and pushes the tag;
   - opens a draft release with the files and generated notes.
3. Check the draft. Add a `## What's new` section at the top with 2–4 `- ` bullets written for users (usewaft.app/whats-new shows only those).
4. Publish it, then run `pnpm deploy` in `site` so the page picks it up.

If it fails after pushing the tag, delete the tag (`git push origin :refs/tags/v<version>`) and run it again. An rc and its final release share an Android version code, so Google Play accepts only one of them.

## Signing

Repo secrets only: `WAFT_KEYSTORE_BASE64` (`base64 -w0 <keystore>`), `WAFT_KEYSTORE_PASSWORD`, `WAFT_KEY_ALIAS`, `WAFT_KEY_PASSWORD`. If any is missing, the Android files are built unsigned and the release notes say so. Windows installers and Linux packages are always unsigned; the macOS app is ad-hoc signed and not notarized.

## In-place updates (desktop)

The desktop app checks `https://github.com/Today20092/waft/releases/latest/download/latest.json` when Settings opens and offers "Restart to update". Updates are signed with Waft's own minisign key, separate from the Android keystore. The public key in `src-tauri/tauri.conf.json` (`plugins.updater.pubkey`) is a **placeholder**, and while it stays one the updater is off: no check, no prompt. To switch it on, the owner:

1. Generates the key pair outside the repo: `pnpm tauri signer generate -w <folder>/waft-updater.key` (it asks for a password).
2. Stores the private key file's contents and the password as repo secrets `TAURI_SIGNING_PRIVATE_KEY` and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`, and backs the key up: an app updates only to bundles signed with the key it shipped with, so losing it strands every install.
3. Pastes the public key (the `.key.pub` file's contents) over the placeholder in `tauri.conf.json` and commits it. **Cut release fails** if the secret is set and the placeholder is still there.

With the secret set, the release builds updater bundles (`bundle.createUpdaterArtifacts`, switched on with `tauri build --config` only then, so CI and local builds need no key), signs them, and the draft job writes `latest.json` from the `.sig` files (`node scripts/release.mjs feed`). Without it, no `latest.json` is published and a warning says so.

GitHub's `/releases/latest/` skips drafts and pre-releases: installed apps are never offered an rc, and nothing until the draft is published. Private keys live only in repo secrets and the owner's backup.
