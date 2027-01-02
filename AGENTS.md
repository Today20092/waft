# Waft

Peer-to-peer file sending: Tauri 2 shell, React UI, one Rust core on iroh. Terms are defined in `GLOSSARY.md`; decisions live in `docs/adr/`.

## PeerDrop first

Waft is the reference application for PeerDrop Protocol v2: the user interface and the wrapper around it. The protocol and the library that moves files live in [`Today20092/peerdrop`](https://github.com/Today20092/peerdrop). Before scoping or claiming transfer work, apply [ADR 0026](docs/adr/0026-peerdrop-first.md):

- **Look upstream first.** `git fetch` PeerDrop and read [the v2 specification](https://github.com/Today20092/peerdrop/blob/main/docs/protocol/peerdrop-v2.md) and its open issues; its `main` is ahead of the release Waft uses. Streaming, resuming, ranges and room checks are already there: use them, and don't build a second version here.
- **Change the protocol there.** Anything that affects the protocol, or that another app would need to transfer a file, is made, tested without Waft and released in PeerDrop. Waft then adopts the release.
- **Keep here** the screens and product policy: whom to trust, where to save, which device holds a send, when to notify. Waft's own messages (`x-waft-…`) and experiments such as [`x-hold`](docs/protocol/x-hold.md) also stay, under PeerDrop's [extension rules](https://github.com/Today20092/peerdrop/blob/main/docs/extensions.md).
- **Existing exceptions:** maintain the [remaining direct paths](docs/plans/peerdrop-first.md) only through parity. Never add a new direct Carrier.

## Licence

Waft is MIT OR Apache-2.0 (ADR 0002). Copy code only from permissive projects, and credit the source in a comment. From copyleft projects (GPL, AGPL), learn the behaviour and write your own code. Prefer open-source dependencies; the allowed licences live in `deny.toml` and `.github/workflows/licences.yml`, which CI checks.

## Off-limits paths

The brand thread owns `docs/brand/` and `src-tauri/icons/`: read them, leave them unedited and unstaged. Stage explicit paths (`git add <path>`); the pre-commit hook refuses those files unless the branch name contains `brand`, and any commit on `main`, and CI fails a PR that touches those paths without a `(brand)` scope.

Other threads share this checkout: leave `main` to them (no stash, pull, reset or checkout there) and work in your own worktree.

## Agent threads

Before you start, look for open PRs and remote branches in the same area and build on them (`docs/branch-workflow.md`), then claim the issue: it is your first write, so two threads never work on the same one. `docs/agents/issue-tracker.md` has the labels and how to hand an issue back.

- `pnpm ticket next [--map <n>]`: `ready-for-agent` issues nobody has claimed, highest priority first (or the sub-issues of map `<n>` in order), active claims and open PRs.
- `pnpm ticket claim <n> --scope <paths...>`: claims the issue for 4 hours and warns when the paths overlap another claim or an open PR. Exit 0 claimed, 2 already claimed or an open PR closes it, 3 lost the race to another thread: pick another issue.
- `pnpm ticket heartbeat <n>` renews the claim on long work; `pnpm ticket pr <n> <url>` records the PR, and a claim with an open PR does not expire; `pnpm ticket release <n> --reason <text>` gives it up. `pnpm ticket status` and `pnpm ticket reap` show and clear expired claims. Every command takes `--json`; an error then is one JSON object with a `reason` and the `next` command.

A claim is a hidden `<!-- waft:claim {...} -->` comment on the issue, plus the `agent:claimed` label and you as assignee. Every reader folds the comments in order, so all threads agree on one winner.

`pnpm worktrees` lists each worktree with its branch, PR state, uncommitted files and `node_modules`. `pnpm worktrees prune` previews removing clean worktrees whose PR merged at the commit they have checked out, and gone branches whose PR merged at their tip, and names its plan; `--apply --plan <id>` does what you reviewed and logs how to undo it. Run it when you finish a task. `pnpm worktrees maintain --apply` also fast-forwards the shared checkout's `main`, unless it has uncommitted changes, a git lock or another branch, and leaves worktrees used in the last day. The owner's T3 Code workflow `waft-maintain` runs it every night at 04:30.

## Module map

- `crates/waft-core`: the core. `Core` (in `lib.rs`) is the facade and the only public entry. No Tauri.
  - `transfer` is the state machine; `transfer/content` imports what a send offers, `transfer/offer_policy` decides who an incoming offer is from and whether it is refused, asked about or taken unasked (unit-tested without a network), `app_tokens` keeps what each PeerDrop program may do (ADR 0022), `transfer/carrier` currently holds the PeerDrop integration and the other adapters (iroh, `localsend`, and `wormhole` over the `peerdrop-wormhole` crate; ADR 0009), `transfer/target` decides where received files land, `transfer/kept` streams a receive into a host's folder and keeps cut-off parts to resume (ADR 0007), `transfer/held_receive` takes a held send once on the recipient (ADR 0013), and `transfer/retry` sends again only what failed, for only those it failed for, folded into the send's History row (ADR 0020).
  - `outbox` retries queued sends and `holding` delivers held ones (ADR 0013); each decides when in a pure, clock-injected planner (`outbox/plan`, `holding/schedule`) with unit tests, `outbox/hand_off` is the sender's side of a held send (which holder takes it, handed over or copied beside a direct offer, its cancel and release), and `outbox/settle` decides how a held send's end settles its entry. `holding/x_hold` carries what follows a hand-off (cancel, release, copies, end) as the open `x-hold` messages on a PeerDrop session (`docs/protocol/x-hold.md`).
  - `notify` decides which notifications a host shows; `notify/wording` words each one and says its tag and where a tap leads, once for the shell and the browser, from `src/i18n/notify.en.json`. Its cases are `src/i18n/notify.cases.json` and `src/i18n/notify.private.cases.json`.
  - `activity` joins Transfers, the Outbox and History into one row for each recipient of each send, saying where it is now (ADR 0024). `place` is pure; `EventBus::emit` feeds it every list the core publishes. Screens look rows up (`src/lib/activity.ts`) and never compare the three lists themselves.
  - `net` holds the iroh endpoint, `net/own_relays` the person's relays and when they stand in for n0's (ADR 0028), `waft_profile` the Waft profile that Contacts' presence and Nearby carry over PeerDrop (`x-waft-profile`, ADR 0022), `blobs` both blob stores and every rule that keeps or frees what is in them (leases, partial downloads; ADR 0015), `platform` the `Platform` and `Storage` seams, `text` the cleaning of names that come from peers, `seal` the encryption of sealed sends (ADR 0012), `my_devices` the group and `synced` the contacts and rules it keeps in step and `faces` each device's own face, set from any of them (ADR 0011, ADR 0017); `my_devices/x_waft` carries all three between devices as `x-waft-…` messages on their PeerDrop session.
  - `peer_link` sends between phones with no network in common: its `PeerLink` trait is the phone's Bluetooth and Wi-Fi, `peer_link/handover` the encrypted exchange (ADR 0025). Android implements it in `src-tauri/src/bluetooth.rs` and the Kotlin plugin. Tests use `peer_link/memory`.
  - Behaviour tests live mostly in `tests_network/`, one file per area (`sending`, `receiving`, `offers`, `pairings`, `devices`, `links`, `queued_sends`, `paused_sends`, `drop_folders`, `discovery`, `codes`, `holders/…`, `bench`, `rest`; none is named after a module of the crate, which it would hide): two or three Cores over loopback. `tests_network.rs` is their harness (`Device`, `pair`, the waits and the helpers several areas use); put a new test in its area's file. Unit tests that need a `Platform` and nothing from it use `platform::test_double::PlainPlatform`.
- `crates/waft-holder`: `waft-holder`, the core with no screen on an always-on machine, holding for its owner's My devices (ADR 0013) and, in volunteer mode, for strangers (`held/volunteer` in the core has every limit). Its config can also turn on a relay for those devices (`relay_server` in the core, behind the feature `relay-server`; ADR 0028, `docs/holder-relay.md`). `control` answers `status`, `health` and `prune` from the running holder. Its Docker image and install guide: `docs/headless-holder.md`; `scripts/smoke-holder.sh` tests the image. Its `Platform` says `headless`, so the core accepts only pairings through its own invite link. `cargo test -p waft-holder`.
- PeerDrop, the open protocol Waft speaks to other apps (ADR 0022), lives in its own repository, [`Today20092/peerdrop`](https://github.com/Today20092/peerdrop): the specification, its test vectors, the `peerdrop` library and the `peerdrop` command. `waft-core` takes the library and its adapter crate `peerdrop-wormhole` from crates.io (`crates/waft-core/Cargo.toml`), and Dependabot opens a PR here for each new release. Change the protocol there and release it; here, finish that PR, and keep the iroh version and `vendor/swarm-discovery` the same in both (`docs/updating-iroh.md`).
- `crates/waft-web`: wasm-bindgen wrapper of the core for the browser, plus the browser adapters.
- `src-tauri`: thin shell: one typed command per `Core` method, one `CoreUpdate` event, desktop/Android adapters. On the Mac, `panel` is the menu bar panel's window (its screen is `src/components/sections/MenuPanel.tsx`), `clipboard` reads what was copied, `finder` serves "Send with Waft", `notifications/mac` posts notifications, and `cli` is the command other apps send with (ADR 0023, ADR 0027, `docs/command-line.md`), with `app_sends` keeping each `--key` to one send.
- `src/core`: the UI's only door to the core: `bindings.ts` (generated), `WaftClient`, Tauri and wasm adapters, React hooks. Screens import from `@/core`, never `@tauri-apps/*` (`pnpm lint` enforces it in `src/routes` and `src/components`).
- `src/routes`, `src/components/sections`: screens and their sections (the owner's UI). `src/ux-prototype` is a dev-only gallery at `/__ux`; it ships in no build.
- `src/components/ui`: coss/Base UI registry components. Re-pull with `pnpm dlx shadcn@latest add @coss/<name>`; icons use Phosphor. Waft's own changes to them are marked `// Waft:`; carry them over when you re-pull.
- `src/styles/tokens.css`: the only place colours, radius and the font family change; the app and the site both import it, and `pnpm test` fails on colour literals anywhere else.
- `services/api`: api.usewaft.app, a Cloudflare Worker with D1, for feedback, crash reports and the anonymous daily count (ADR 0008). Its own package: `pnpm check && pnpm test` there.
- `skills/send-with-waft`: the skill for agents that send with the `waft` command, which prints it (`waft skill`). Change it with the command.
- `packaging/raycast`: the Raycast extension, an npm package of its own (Raycast's store requires npm) that runs the `cli` command. Its tests run with `pnpm test`; `npm run build` and `npm run lint` there.
- `vendor/`: patched forks of `iroh-blobs` and `swarm-discovery` (see the root `Cargo.toml`). Change them only to carry an upstream fix.
- `site`: usewaft.app, its own Astro package. Adding or moving its components: read `docs/site-structure.md`. `pnpm deploy` there builds the web app (`pnpm build:web`, so set `WASM_BINDGEN` as under Build and test), adds it at the addresses in `site/scripts/app-pages.json` (one per screen; `src/routes/routes.test.ts` checks them and their security headers), and deploys to Cloudflare. Deploy only from an up-to-date `main` (`git fetch` and a worktree at `origin/main`), with Wrangler logged in (`pnpm -C site exec wrangler whoami`).

## Writing and reviewing code

Keep each module's interface small and its behaviour inside (ADR 0003): the core owns state, and the UI only displays and asks. Mark unbuilt paths `// TODO(waft): …` and return `CoreError::Unimplemented`.

Before you open a PR, and when you review one, read `CODING_STANDARDS.md`: module, UI and lifecycle rules, how to check a review finding, and the whole-epic review that ends multi-PR work.

## Read when you need it

- What Waft is for and what it won't do: `PRODUCT.md`. Colours, type, spacing and components: `DESIGN.md`.
- What works between which devices, and the rows only a person can test: `docs/testing/transfer-matrix.md`.
- Changing a command agents call (`waft`, `waft-holder`, `pnpm ticket`, `pnpm worktrees`, `pnpm bench`): `docs/agents/agent-tools.md` has their jobs, handles and shape tests.
- The Play listing, its forms and testers: `docs/play/README.md`.

## Typed bridge

Rust types are the source of truth: events are `CoreUpdate` variants and errors are `CoreError`. After changing a `Core` method, a command or any type crossing the bridge:

1. Add or update the command in `src-tauri/src/lib.rs` (`specta_builder`) and the same snake_case name in `crates/waft-web/src/lib.rs` (`call`), reading each argument by its Tauri name (`arg("deviceId")`); `src/core/wasm-adapter.test.ts` checks both.
2. Run `pnpm bindings` to regenerate `src/core/bindings.ts`, and commit it.

## Build and test

Set these first; one target dir is shared to save space on C:. Keep incremental builds on (Cargo's default for dev): an edit then rebuilds in about half the time. Eight test threads finish the suite in about 57 s instead of 76 s; more than that gives flaky timeouts (`.cargo/config.toml` keeps four for CI):

```sh
export CARGO_TARGET_DIR=C:/Users/User/.cache/waft-target RUST_TEST_THREADS=8
```

Worktrees share that folder but build their own copy of the workspace crates. How that works, and how to free disk space: `docs/branch-workflow.md`, section 6.

**Agents merge when every check is green, the review bot's `ponytail-review` included.** It starts when a pull request is marked ready. Security changes and changes to the checks need more, and releases are the owner's: `docs/branch-workflow.md`, section 4.

**Docs-only changes merge at once, without asking.** A branch that changes only Markdown files or `docs/` (never `docs/brand/`, nor `site/`, whose Markdown pages ship), such as research notes: the pre-push hook and CI run only the lint (formatting, ADR numbers, file paths named in docs) and `ci-ok` passes in about a minute, and you open the PR and run `gh pr merge <n> --squash --auto`. `main` requires `ci-ok` from everyone, admins included, so `--admin` no longer skips CI. Leave out `--delete-branch`: it can switch the shared checkout.

`pnpm install` turns on `.githooks/pre-push`, which runs `pnpm check:changed` (lint, doc paths, typecheck and tests for what your branch changed) and `cargo fmt --all --check`, regenerates the bindings when a bridge type's file changed, and checks and builds the site when `site/` changed; run it yourself before pushing. A red hook is a red CI run caught early: fix it, then push. `pnpm check:all` runs everything CI does (bar the phone builds); run it before calling a change done.

- Rust: CI runs the tests with cargo-nextest (`.config/nextest.toml`), which retries a failing test twice and marks it FLAKY; on `main` each FLAKY test gets an open issue labelled `flaky` (`scripts/flaky-issues.mjs`), a bug to fix. A timed-out wait in a `tests_network` test prints the core's state and the events it saw, so start there. In those tests, wait with `Device::until` or `Device::wait`, never a fixed sleep (`no_bare_sleeps` fails on one). Locally, `cargo test -p waft-core` (one module: `cargo test -p waft-core <name>`), `cargo test -p waft` for the shell, and `cargo clippy --workspace --all-targets -- -D warnings`.
- Browser core: `cargo clippy -p waft-web -p waft-core --target wasm32-unknown-unknown -- -D warnings` (test dependencies don't build for wasm, so no `--all-targets`). ring needs clang: `CC_wasm32_unknown_unknown="C:/Program Files/LLVM/bin/clang.exe"`, `AR_wasm32_unknown_unknown="C:/Program Files/LLVM/bin/llvm-ar.exe"`.
- Browser build: `pnpm build:wasm` (or `pnpm build:web`) needs `wasm-bindgen` CLI **0.2.131**, matching the crate: `export WASM_BINDGEN=C:/Users/User/.cache/waft-tools/bin/wasm-bindgen.exe`. Delete `public/wasm` afterwards; it is build output.
- Licence check: `pnpm check:all` runs `cargo deny check advisories licenses`, so install cargo-deny once: `cargo install cargo-deny --locked`.
- Size, connections and speed: `pnpm bench [group]` reports sizes, holds connection counts (`counts`) to `bench/budgets.json`, and times finding, pairing and sending (`net`); CI runs each group after its build. Size growth never fails CI. A count over budget fails and prints the command that finds the cause; keep growth worth its cost with `pnpm bench counts --accept "<reason>"`, which shows in the PR diff. Proving a change faster or smaller, or reading a timing: read `docs/performance.md`.
- Proving a UI, transfer or phone change works (screenshots, a real send, a second instance): read `.claude/skills/run-waft/SKILL.md`. `pnpm e2e:gallery` screenshots every `/__ux` state; `pnpm e2e:transfer` pairs two browsers and sends a file.
- App: `pnpm tauri dev`. A second instance on the same PC (two-device tests): a debug build with `WAFT_DATA_DIR=<empty folder>` gets its own state and device key and skips the single-instance guard.

## Android, iOS and releases

- Building, installing, signing or testing on a phone: read `docs/android.md`, and use `scripts/android-debug.sh` (its `shot` step takes small screenshots).
- Building or testing the iOS app: read `docs/ios.md`. There is no Mac: CI's `iOS` workflow builds for the Simulator with `scripts/ios-sim.sh` and uploads screenshots. It runs on `main`, not on PRs (bar iOS-only files); run it on a branch with `gh workflow run ios.yml --ref <branch>`.
- Changing the version, the release workflow or the desktop updater: read `docs/releasing.md`. The version changes only through `node scripts/release.mjs set <version>`.
- Updating iroh, `iroh-blobs`, `swarm-discovery` or any `iroh-*` crate (or answering the weekly "iroh updates available" issue): read `docs/updating-iroh.md`.

## Features and the website

usewaft.app tracks every user-facing feature, so each one has a GitHub issue with a board label that moves with the work: `planned` when filed, `building` when its first PR opens, `done` once a release ships it (usewaft.app/ideas reads these labels). One thread owns a release; claim it first (`docs/releasing.md`). It isn't finished until the site shows it: its `## What's new` bullets name the features it shipped, and the site deploys after publishing (`docs/releasing.md`).

One feature is one issue and one PR. Put the spec in the issue body; when the work needs a supporting change (a shared component, a doc), add it to the same issue and PR as its own commit rather than filing a second issue or stacking PRs. Split only when the owner asks. File several related findings as one parent issue with a checklist or sub-issues, not as loose issues.

Write PR descriptions, issue comments and discussion updates for a person who hasn't seen the code: plain words, short sentences, what changed for them first.
