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
- **The anonymous daily count is opt-in for everyone.** We considered splitting by region (asking first only in the EU and UK) and rejected it: region settings are often wrong, it would need two code paths, and asking everyone fits the brand. The ask appears once, on the home screen at the launch after the first successful transfer (never over a transfer's result); nothing is sent before Share. Users see it as "Share whether your sends work?"; "count" stays an internal word. The count has no install ID. It holds the platform, app version, a "first count this week" flag (so weekly users can be counted without an ID), and yesterday's transfer counts and bytes, rounded to 10 MB and split by method. Data volume and the relay share are the evidence for or against a paid relay.
- **The web app sends no count, and isn't measured.** Cloudflare Web Analytics (cookieless) counts the website's pages only. /receive and /pair are left out because their URLs carry share and pairing tickets, which the analytics script could report.
- **No voting on ideas yet**, because voting without accounts invites spam.

## Consequences

- The privacy policy now describes the count, reports and retention, and the Play Data safety answers match it.
- Without an ID we can't measure retention, only daily and weekly totals. "Weekly users" is the number of devices whose first count in a Monday-to-Sunday week arrived that week.
- Anyone can send a count, so a script on many networks could inflate /stats past the per-network rate limit. If the numbers look off, the app can sign its counts.
- Play install numbers are entered by hand (`PLAY_INSTALLS` in `services/api/wrangler.jsonc`) until reading Play's install reports is worth the setup.

## Settled details

The owner settled these on 2026-12-03 with the feature spec; they shipped in #90, #92, #93 and #95.

1. No CLI / AI-agent version.
2. Feedback: one form, no account. In app at Settings → Help & feedback, on usewaft.app (incl. /receive). Choices: "Something's broken" / "I have an idea" / "Other", free text, optional email for a reply. Failed-transfer error notices get a "Report this" action that opens the form prefilled with the error. No shake-to-report.
3. Diagnostics attached and shown in the form, each removable: app version, platform + OS version, connection method (direct / relay / LocalSend / Wormhole), recent error codes. Never file names, contact names, device keys, node IDs or IPs.
4. Crash reports ask first, all platforms: on crash save a local note; on next launch "Waft closed unexpectedly last time. Send a report?" showing exactly what's sent. Nothing sent silently. Play vitals is a bonus.
5. Anonymous daily count: no install ID, at most one per day, contains platform, app version, and yesterday's completed / failed transfer counts with method mix (direct/relay/LocalSend/Wormhole), and yesterday's total bytes sent, rounded to the nearest 10 MB, split direct vs relay. No per-file sizes, names, contacts, country. Worker never stores IPs. Consent: ask everyone once, on the home screen at the next launch after the first successful transfer: "Share whether your sends work? Once a day, Waft tells us how many sends finished and how many failed. No names, no files, nothing that points to you.", today's numbers so far, "No thanks · Share" and "See exactly what's sent" (wording changed in #223). Nothing is sent before Share. Settings has a "Share whether sends work" switch that shows the exact payload in plain words, explained simply and visually. No ping from the web app.
6. Backend: one Cloudflare Worker at api.usewaft.app in a new package `services/api` (separate from `site`). Handles feedback, crash reports, the daily count, the stats endpoint, and the done-email webhook. Storage: D1/KV/Analytics Engine as fits. Spam: per-network rate limit + length caps; Turnstile on the website form only.
7. Inbox: reports become issues in a new private repo `Today20092/waft-feedback` (fine-grained token scoped to issues on that repo only). Owner promotes good ones to the public `waft` repo with GitHub's Transfer issue; document that flow in `docs/feedback.md`, so moving to public at scale is a known path.
8. Done email: reporter emails live only in the Worker's store, never in issues. When an issue closes as completed (GitHub webhook → Worker), email the reporter once from feedback@usewaft.app ("what you asked for is in Waft X"), then delete the address. Use Cloudflare Email Sending; set up the domain yourself.
9. Public kanban board at usewaft.app/ideas, built from public `waft` issues by label: Heard → Planned → Building → Done, plus a collapsed "Not doing" list with one-line reasons. No voting. Seed an idea card "Faster relay (paid)".
10. Public live stats at usewaft.app/stats from the Worker, cached hourly: daily/weekly users per platform, transfers this week and total, data moved (GB) this week and total, relay share (transfers and GB), total downloads (GitHub release assets + Play), website visitors, GitHub stars. Play installs via the Play Developer Reporting API with a service account you create; if that API can't work, a hand-maintained number with a note.
11. Cloudflare Web Analytics on usewaft.app including /receive: verify it's on and collecting; enable it if not.
12. Defaults: core records recent error codes and daily counts and persists them itself; the Tauri shell does the HTTP send (add the smallest client needed); English strings in the existing i18n files.

## Addendum: why sends don't go straight through (2026-12-08)

The count showed whether sends finished, but not why some didn't, so trouble connecting directly was invisible: a send that can't connect waits in the Outbox, goes to a Holder or goes Stale, and none of those was counted. The count now adds five numbers, still counts only:

- `declined` and `failed_network` (couldn't connect, no answer, connection broke): both are part of `failed`, so `failed` keeps its meaning and older numbers stay comparable.
- `held`: completed sends a Holder delivered. Before this they were counted as `direct`.
- `held_unreachable`: sends handed to a Holder because the contact showed online but this device couldn't reach it (ADR 0013, #162).
- `stale`: queued sends that waited 7 days.

The first three come from History; the last two are Outbox events, which the core counts as they happen, only after consent. Older apps leave the fields out and the Worker stores 0. The "What's sent" sheet, usewaft.app/stats and the privacy page show them.

## Addendum: how often a send arrives, and how fast (2026-12-24)

`stale` says how many sends gave up, but not how many arrived or how long they took (#325). The count adds six numbers about sends that went through the Outbox, still counts only:

- `delivered_1m`, `delivered_1h`, `delivered_24h`, `delivered_7d`: sends whose recipient's confirmation reached the sender within that time of being queued. Each includes the ones before it.
- `undelivered`: the rest. The send turned 7 days old, its last held copy can't be opened, or the user cleared one away that had already given up.
- `via_holder`: of all those, sends a Holder took.

The delivery rate for a time is its count divided by `delivered_7d + undelivered`.

- **Each send counts once**, when it closes or turns 7 days old, so sends still waiting don't move the rate. The age runs from when it was queued: pressing Keep doesn't start it again. A held copy that is lost puts the send back in the queue, so it counts only when it closes or turns 7 days old. A send to several people is one per person.
- **Left out:** cancelled and declined sends, sends a Holder calls delivered without the recipient's receipt, sends that went straight through without waiting in the Outbox, and sends queued by a version before this one.
- **Only after consent.** Turning the switch off and on again drops what was counted in between.
- **It is measured at the sender, which bends it two ways.** A lost or wiped phone never reports, so the rate reads high. A sender that is off when the receipt arrives counts the send from when it hears, so a time can read slow.
