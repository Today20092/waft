# Feedback, crash reports and stats

How reports reach us and how the public numbers are made. The decisions are in [ADR 0008](adr/0008-anonymous-counts-and-feedback.md); the backend is `services/api`.

## Where reports land

| From                                                                              | Sent to                         | Spam guard                     |
| --------------------------------------------------------------------------------- | ------------------------------- | ------------------------------ |
| App: Settings → Help & feedback, "Report this" on a failed transfer, crash prompt | `POST api.usewaft.app/feedback` | 5 per minute per network       |
| Website and web app (/receive)                                                    | same                            | Turnstile, plus the rate limit |

Anyone can claim to be the app, so all sources share a cap of 300 reports a day (`FEEDBACK_PER_DAY`), and a queue of 500 unfiled reports (`MAX_PENDING`) takes no more until the inbox workflow drains it. Both answer `429 slow_down`, like the rate limit.

Each report becomes an issue in the private repo [Today20092/waft-feedback](https://github.com/Today20092/waft-feedback). Labels: `bug`, `idea`, `other` or `crash`, plus `from-app`, `from-web` or `from-site`.

How it gets there depends on which secret the Worker has:

- **`GITHUB_TOKEN` set:** the Worker files the issue at once, as the token's owner.
- **No token (today):** the Worker queues the issue in D1 (`pending`), and the inbox repo's workflow `File queued reports` (`inbox.yml`) files them hourly, or at once with `gh workflow run inbox.yml -R Today20092/waft-feedback`. It authenticates to `GET`/`POST /inbox` with `INBOX_SECRET` and uses its own repo-scoped token. To switch to instant filing, create a fine-grained token (Issues: read and write, `waft-feedback` only) and `wrangler secret put GITHUB_TOKEN`.

## Crash files

A panic leaves two files in the app's data folder (Windows: `%APPDATA%\app.usewaft.desktop`; macOS: `~/Library/Application Support/app.usewaft.desktop`; Linux: `~/.local/share/app.usewaft.desktop`; or `WAFT_DATA_DIR` in a debug build):

- `last-crash.log`: every panic of the last run that had one, with the time, version, thread and backtrace. It stays after a clean exit and is never sent, so it can name files: ask before you share it. Read this first when the desktop app dies or won't start.
- `crash-note.txt`: the short, redacted note behind the crash prompt. Sending, dismissing or a clean exit deletes it.

A crash inside a system library (an access violation in a driver or WebView2) is not a panic: look in Windows' Event Viewer, under Application.

## Share log

Settings → Help & feedback → **Share log** (`src-tauri/src/log_share.rs`) shows the newest 32 KB of the app's log, then hands that exact text to Android's share sheet, or copies it on a computer. We receive nothing unless the person sends it to us. It leaves out Debug entries, absolute paths, the user name, addresses and long keys, and folds repeated lines. A log message that names a file without its path is not caught, so never log a name at Info or above.

## Triage

1. Read new issues in `waft-feedback`. Close spam and duplicates as "not planned"; no email goes out.
2. To make one public, use **Transfer issue** (the issue's right-hand sidebar) to `Today20092/waft`. Edit out anything personal first. The reply token in the body moves with it, so the done email still works.
3. On the public repo, add a board label: `heard`, `planned`, `building`, `done` or `not-doing`. usewaft.app/ideas shows issues with these labels within a minute or so: the `Board data` workflow (`.github/workflows/board.yml`, running `scripts/board-data.mjs`) sends them to the Worker on every issue change and hourly, because GitHub rate-limits its API from Cloudflare's shared addresses, with conventional prefixes like `feat(ios):` dropped from titles. An issue with several board labels shows in the furthest column. A `not-doing` card shows the first line of the issue's last comment as its reason.
   The board at usewaft.app/ideas reads `api.usewaft.app/ideas` (`site/src/data/board.ts`), so to add or move a card there, change its label; nothing on the site is edited. The Features page, the flower on the homepage and "Coming next" on What's new show the main features in plain words from `site/src/data/features.ts`, and take each one's place (building, planned, idea) from the same board when the site builds.
   Votes are 👍 reactions on the issue. Open columns are sorted by them, most first (`boardFrom` in `services/api/src/logic.ts`). Reactions don't fire issue events, so new votes show after the hourly run.
4. When it ships, close the issue as **completed**. If the reporter left an email, the Worker sends one "it's done" email and deletes the address.

When the inbox gets busy, the same flow scales: transfer more, or point `INBOX_REPO` at the public repo once reports no longer need screening.

## The anonymous daily count

Sent by the app at most once a day, only after the person taps Share on "Share whether your sends work?", to `POST /ping`. The Worker adds it to that day's totals in D1 (`daily` table) and keeps nothing else. A report over 10,000 sends or 1 TB is refused, and `daily` takes at most 100 versions a day (`VERSIONS_PER_DAY`); after that, a version not yet seen that day counts as `other`.

`GET /health` answers `{"ok":true}` while the Worker and D1 work, and `503` when D1 fails, for uptime checks.

## Public numbers

`GET api.usewaft.app/stats` (cached for an hour) feeds usewaft.app/stats:

| Number                               | Source                                                                                                                                                 |
| ------------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------ |
| Daily users per platform             | Counts received yesterday (UTC)                                                                                                                        |
| Weekly users per platform            | Counts flagged "first this week" in the last full Monday-to-Sunday week                                                                                |
| Transfers, data moved, relay share   | Sums of the daily counts                                                                                                                               |
| Why sends didn't go straight through | Sums of the daily counts: declined, couldn't connect, delivered by a holder, handed to a holder because the contact couldn't be reached, waited 7 days |
| Sends that had to wait               | Sums of the daily counts: the share confirmed within each time, of the sends settled in the last 7 days (ADR 0008)                                     |
| GitHub downloads, stars              | Sent by the `Board data` workflow (installers only; signatures and `latest.json` skipped)                                                              |
| Play installs                        | `PLAY_INSTALLS` in `services/api/wrangler.jsonc`, updated by hand from Play Console → Statistics                                                       |
| Website visitors (7 days)            | Cloudflare Web Analytics via the GraphQL API                                                                                                           |

## Secrets

Set with `wrangler secret put` in `services/api`:

| Secret                | What it is                                                                                                                    |
| --------------------- | ----------------------------------------------------------------------------------------------------------------------------- |
| `GITHUB_TOKEN`        | Optional. Fine-grained token: Issues read and write on `waft-feedback` only. Without it, reports queue for the inbox workflow |
| `INBOX_SECRET`        | Shared with the `waft-feedback` repo secret of the same name, for `/inbox`                                                    |
| `SYNC_SECRET`         | Shared with the `waft` repo secret of the same name, for `POST /github-data`                                                  |
| `WEBHOOK_SECRET`      | Shared with the `issues` webhooks on `waft` and `waft-feedback`                                                               |
| `TURNSTILE_SECRET`    | Turnstile widget "usewaft feedback"                                                                                           |
| `CF_ANALYTICS_TOKEN`  | Cloudflare account token, Account Analytics Read only                                                                         |
| `FCM_SERVICE_ACCOUNT` | Firebase service account JSON for FCM, to wake phones with a push (ADR 0016)                                                  |

## Deploying

```sh
cd services/api
pnpm install
pnpm migrate   # new files in migrations/
pnpm deploy
```
