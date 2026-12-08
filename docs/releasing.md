# Releasing

Cutting a release is the owner's call. Read this before you change the version, the release workflow or the desktop updater.

## Version

`package.json` holds the version. `tauri.conf.json` reads it; `Cargo.toml` and `Cargo.lock` hold copies. Change it only with `node scripts/release.mjs set <version>`; `pnpm test` fails when they drift. It also writes the Android version code to `tauri.conf.json` (`bundle.android.versionCode`): major·10^7 + minor·10^4 + patch·100 + rc, with 99 for the final release, so each rc reaches Google Play with a higher code than the one before. Versions start at 0.8.0 and look like `X.Y.Z` or `X.Y.Z-rc.N` (patch up to 99, rc up to 98). There is no nightly channel.

## Cut a release

Another thread may be releasing already. First run `gh release list --limit 5` and `gh run list --workflow release.yml --limit 3`: a draft release or a running **Cut release** belongs to that thread, so wait for it or finish it instead of starting another.

1. Merge a PR that runs `node scripts/release.mjs set <version>`. `main` requires CI and the workflow can't push a bump commit, so it stops early if `main` isn't at the version.
2. Run Actions → **Cut release** on `main` with the version, without `v`: `gh workflow run release.yml -f version=0.8.0-rc.1`. Add `-f dry_run=true` to build without pushing or releasing. The workflow:
   - builds the Windows installers (NSIS and MSI; NSIS only for a pre-release, because MSI takes numeric versions), the Android APK and AAB, and the macOS and Linux packages (`package.yml`, which CI runs too: a universal .dmg, an AppImage and a .deb, each launched by `scripts/smoke-*.sh`);
   - tags the commit it built as `v<version>` and pushes the tag;
   - opens a draft release with the files and generated notes.
3. Check the draft. Add a `## What's new` section at the top with 2–4 `- ` bullets written for users (usewaft.app/whats-new shows only those).
4. Publish it, then deploy the site so the page picks it up: from a worktree at an up-to-date `origin/main`, with `WASM_BINDGEN` set (AGENTS.md, Build and test) and Wrangler logged in (`pnpm -C site exec wrangler whoami`), run `pnpm -C site deploy`. It builds the web app for `/receive` first, then the site, then uploads both.

If it fails after pushing the tag, delete the tag (`git push origin :refs/tags/v<version>`) and run it again.

## Signing

Repo secrets only: `WAFT_KEYSTORE_BASE64` (`base64 -w0 <keystore>`), `WAFT_KEYSTORE_PASSWORD`, `WAFT_KEY_ALIAS`, `WAFT_KEY_PASSWORD`. If any is missing, the Android files are built unsigned and the release notes say so. Windows installers and Linux packages are always unsigned; the macOS app is ad-hoc signed and not notarized.

## Updates

Each install updates the way its platform expects. Settings → About shows the version and either "Up to date" or the update.

The desktop app checks the feed at launch and every 6 hours while it runs, even hidden in the tray, and downloads a newer version in the background, verifying its signature before anything installs. With **Install updates automatically** on (the default, in Settings → About; a core `Settings` field), it installs once Waft has been idle for 5 minutes: the window closed to the tray or minimized, and `Core::busy()` false (no running transfer, open link or code share, question waiting for an answer, Outbox delivery, or held send moving). It then relaunches as it was: in the tray if the window was closed, on screen if it was minimized (the relaunch follows how Waft was running, not a login launch's `--hidden`). Debug builds never install by themselves. Quitting (tray Quit) installs a ready update too, with no relaunch, unless the install is manual-only or `busy()` is true. A `Ready` update that is still not installed after 48 hours (the window never left the screen) shows the "Restart to update" toast even with the setting on, once per launch. The verified download is kept in the app cache folder as `update-<version>.<ext>`, not in memory; it is reused after a restart and deleted once that version (or a newer one) is running. On Windows the plugin's `on_before_exit` closes the core before the installer ends the process. The next window open shows "Updated to Waft X" once. `update-attempt.json` in the app data folder records each install; after two failed installs of one version it waits for "Try again". With the setting off, or where it can't install unattended, the toast and "Restart to update" do it on request. Sideloaded Android apps say so in a toast at launch.

| Installed from                        | How it updates                                                                                                                                                                                                                                                                                                        |
| ------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Windows installer, winget, Chocolatey | In place, by itself when idle: the new NSIS installer runs silently (`installMode: quiet`, per user, no UAC prompt). An install under Program Files can't, so the setting is disabled there and "Restart to update" stays (an MSI install gets the MSI, from the `windows-x86_64-msi` feed key, with one UAC prompt). |
| macOS `.dmg`, Homebrew                | In place, by itself when idle: the app bundle is swapped. If the folder holding `Waft.app` isn't writable by this user, it is manual-only (an AppImage in an unwritable folder too), because the plugin would show an administrator password dialog. The cask sets `auto_updates`, so `brew upgrade` leaves it alone. |
| Linux AppImage                        | In place, by itself when idle: the AppImage file is replaced.                                                                                                                                                                                                                                                         |
| Linux `.deb`                          | In place, on request only: the new `.deb` is installed with `dpkg` after a password prompt, so the setting is disabled.                                                                                                                                                                                               |
| Android, Google Play                  | Play updates it; the app never checks.                                                                                                                                                                                                                                                                                |
| Android APK, Obtainium                | The app reads the feed and, when a newer version exists, "Download" opens the latest release. Obtainium updates on its own.                                                                                                                                                                                           |
| iPhone (planned)                      | The App Store.                                                                                                                                                                                                                                                                                                        |
| Browser                               | Always the deployed version.                                                                                                                                                                                                                                                                                          |

All of these read one feed, `https://github.com/Today20092/waft/releases/latest/download/latest.json`. GitHub's `/releases/latest/` skips drafts and pre-releases, so nobody is offered an rc, and nothing changes until a draft is published. While only pre-releases exist the feed is a 404, which the app treats as "no answer" and shows nothing.

The feed and desktop bundles are signed with Waft's own minisign key, separate from the Android keystore. The public key is in `src-tauri/tauri.conf.json` (`plugins.updater.pubkey`); the private key and its password are the repo secrets `TAURI_SIGNING_PRIVATE_KEY` and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`, backed up by the owner. An app updates only to bundles signed with the key it shipped with, so losing the key strands every install.

With the secret set, the release builds updater bundles (`bundle.createUpdaterArtifacts`, switched on with `tauri build --config` only then, so CI and local builds need no key) and the draft job writes `latest.json` from the `.sig` files (`node scripts/release.mjs feed`). The updater looks up `{os}-{arch}-{bundle}` before `{os}-{arch}`, so the feed lists `windows-x86_64-msi` (stable releases only; pre-releases ship NSIS alone), `linux-x86_64-deb` and `linux-x86_64-appimage` as well as `linux-x86_64`; without the `-deb` entry a `.deb` install would download the AppImage and fail to install it. Without the secret, no `latest.json` is published and a warning says so.

## Package managers

Publishing a stable release (not an rc) runs `.github/workflows/distribute.yml`, which hands it to winget and Chocolatey. Homebrew follows on its own. Run it again for a tag with `gh workflow run distribute.yml -f tag=v<version>`.

| Manager    | Install                                   | How it's kept current                                                                                                                                                                                                                     | Needs                                                                                                                                                                                                                                                                      |
| ---------- | ----------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| winget     | `winget install Waft.Waft`                | `distribute.yml` opens a PR on [microsoft/winget-pkgs](https://github.com/microsoft/winget-pkgs) with [winget-releaser](https://github.com/vedantmgoyal9/winget-releaser).                                                                | Repo secret `WINGET_TOKEN`: a classic PAT with `public_repo` and `workflow`, from an account with a fork of winget-pkgs. winget-releaser only updates an existing package, so the first stable version is submitted once by hand: [`komac new`](#first-winget-submission). |
| Chocolatey | `choco install waft`                      | `distribute.yml` fills in `packaging/chocolatey/` with the installer's URL and SHA-256 and pushes it. Each version waits for Chocolatey's moderation.                                                                                     | Repo secret `CHOCOLATEY_API_KEY` from a [community.chocolatey.org](https://community.chocolatey.org/account) account. Without it the package is packed but not pushed.                                                                                                     |
| Homebrew   | `brew install --cask today20092/tap/waft` | [Today20092/homebrew-tap](https://github.com/Today20092/homebrew-tap) checks every 6 hours, installs the new `.dmg` on a Mac, then commits the cask. It follows the newest stable release, or the newest pre-release while there is none. | Nothing.                                                                                                                                                                                                                                                                   |

Missing secrets show as warnings on the run, not failures. The cask clears macOS's quarantine flag after install because the app isn't notarized yet; remove its `postflight_steps` once it is.

### First winget submission

Once, for the first stable release, with [Komac](https://github.com/russellbanks/Komac) (`winget install RussellBanks.Komac`) and a GitHub token in `GITHUB_TOKEN`. It asks for any field the flags leave out, then opens the PR on winget-pkgs:

```sh
komac new Waft.Waft --version <version>   --urls https://github.com/Today20092/waft/releases/download/v<version>/Waft_<version>_x64-setup.exe   --package-locale en-US --publisher Waft --publisher-url https://usewaft.app   --package-name Waft --package-url https://usewaft.app --moniker waft   --license "MIT OR Apache-2.0" --license-url https://github.com/Today20092/waft/blob/main/LICENSE-MIT   --short-description "Send files between devices and to anyone, directly and encrypted."   --submit
```
