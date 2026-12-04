# 0008: Feedback, crash reports and anonymous counts

Status: accepted (2026-12-03)

## Context

Waft's users aren't developers. A GitHub issue needs an account, so they had no way to report a bug or ask for a feature, and we couldn't tell how many people use Waft or how often transfers fail. Waft promises no accounts and no tracking; whatever we add has to keep that promise and be easy to explain.

## Decision

- **One backend, `services/api`, at api.usewaft.app.** It is a Cloudflare Worker, separate from the site so a site deploy can't break reports. It stores per-day totals and reply addresses in D1 and never stores an IP address. The rate limiter keys on the IP in memory only.
- **Feedback and crash reports become issues in a private inbox repo**, `waft-feedback`. The owner promotes good ones to the public repo with GitHub's Transfer issue, and the public board at usewaft.app/ideas reads the public repo (`docs/feedback.md`). User text sits in a code fence, so it can't @mention anyone.
- **Reply addresses never enter an issue.** An issue carries a random token. When it closes as completed (a GitHub webhook on both repos), the Worker emails the person once and deletes the address. Unused addresses are deleted after a year.
- **Diagnostics are shown and can be removed:** app version, platform and OS, how transfers connected, recent error codes. No file names, contact names, device keys, node IDs or IPs.
- **Crash reports ask first.** A crash leaves a note on the device; the next launch asks whether to send it and shows what would be sent.
- **The anonymous daily count is opt-in for everyone.** We considered splitting by region (asking first only in the EU and UK) and rejected it: region settings are often wrong, it would need two code paths, and asking everyone fits the brand. The card appears once, after the first successful transfer; nothing is sent before Allow. The count has no install ID. It holds the platform, app version, a "first count this week" flag (so weekly users can be counted without an ID), and yesterday's transfer counts and bytes, rounded to 10 MB and split by method. Data volume and the relay share are the evidence for or against a paid relay.
- **The web app sends no count, and isn't measured.** Cloudflare Web Analytics (cookieless) counts the website's pages only. /receive and /pair are left out because their URLs carry share and pairing tickets, which the analytics script could report.
- **No voting on ideas yet**, because voting without accounts invites spam.

## Consequences

- The privacy policy now describes the count, reports and retention, and the Play Data safety answers match it.
- Without an ID we can't measure retention, only daily and weekly totals. "Weekly users" is the number of devices whose first count in a Monday-to-Sunday week arrived that week.
- Anyone can send a count, so a script on many networks could inflate /stats past the per-network rate limit. If the numbers look off, the app can sign its counts.
- Play install numbers are entered by hand (`PLAY_INSTALLS` in `services/api/wrangler.jsonc`) until reading Play's install reports is worth the setup.
