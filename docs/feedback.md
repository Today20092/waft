# Feedback, crash reports and stats

How reports reach us and how the public numbers are made. The decisions are in [ADR 0008](adr/0008-anonymous-counts-and-feedback.md); the backend is `services/api`.

## Where reports land

| From                                                                              | Sent to                         | Spam guard                     |
| --------------------------------------------------------------------------------- | ------------------------------- | ------------------------------ |
| App: Settings → Help & feedback, "Report this" on a failed transfer, crash prompt | `POST api.usewaft.app/feedback` | 5 per minute per network       |
| Website and web app (/receive)                                                    | same                            | Turnstile, plus the rate limit |

Each report becomes an issue in the private repo [Today20092/waft-feedback](https://github.com/Today20092/waft-feedback). Labels: `bug`, `idea`, `other` or `crash`, plus `from-app`, `from-web` or `from-site`.

## Triage

1. Read new issues in `waft-feedback`. Close spam and duplicates as "not planned"; no email goes out.
2. To make one public, use **Transfer issue** (the issue's right-hand sidebar) to `Today20092/waft`. Edit out anything personal first. The reply token in the body moves with it, so the done email still works.
3. On the public repo, add a board label: `heard`, `planned`, `building`, `done` or `not-doing`. usewaft.app/ideas shows issues with these labels. A `not-doing` card shows the first line of the issue's last comment as its reason.
4. When it ships, close the issue as **completed**. If the reporter left an email, the Worker sends one "it's done" email and deletes the address.

When the inbox gets busy, the same flow scales: transfer more, or point `INBOX_REPO` at the public repo once reports no longer need screening.

## The anonymous daily count

Sent by the app at most once a day, only after the person taps Allow, to `POST /ping`. The Worker adds it to that day's totals in D1 (`daily` table) and keeps nothing else.

## Public numbers

`GET api.usewaft.app/stats` (cached for an hour) feeds usewaft.app/stats:

| Number                             | Source                                                                                           |
| ---------------------------------- | ------------------------------------------------------------------------------------------------ |
| Daily users per platform           | Counts received yesterday (UTC)                                                                  |
| Weekly users per platform          | Counts flagged "first this week" in the last full Monday-to-Sunday week                          |
| Transfers, data moved, relay share | Sums of the daily counts                                                                         |
| GitHub downloads, stars            | GitHub API (installers only; signatures and `latest.json` skipped)                               |
| Play installs                      | `PLAY_INSTALLS` in `services/api/wrangler.jsonc`, updated by hand from Play Console → Statistics |
| Website visitors (7 days)          | Cloudflare Web Analytics via the GraphQL API                                                     |

## Secrets

Set with `wrangler secret put` in `services/api`:

| Secret               | What it is                                                        |
| -------------------- | ----------------------------------------------------------------- |
| `GITHUB_TOKEN`       | Fine-grained token: Issues read and write on `waft-feedback` only |
| `WEBHOOK_SECRET`     | Shared with the `issues` webhooks on `waft` and `waft-feedback`   |
| `TURNSTILE_SECRET`   | Turnstile widget "usewaft feedback"                               |
| `CF_ANALYTICS_TOKEN` | Cloudflare account token, Account Analytics Read only             |

## Deploying

```sh
cd services/api
pnpm install
pnpm migrate   # new files in migrations/
pnpm deploy
```
