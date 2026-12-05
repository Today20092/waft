# Feedback, crash reports, anonymous counts, ideas board and stats

Spec settled with the owner on 2026-12-03. Decisions are final.

## Rules

- Never ask the user anything. Do every setup step yourself: `gh`, `wrangler`/Cloudflare MCP, and the `browse` MCP (the user's logged-in Helium browser) for dashboards (Cloudflare, GitHub, Google Play Console, Google Cloud). If a step is truly impossible, record it in the final report with exactly what is missing and carry on with everything else.
- Follow AGENTS.md: licence rule, off-limits paths (`docs/brand/`, `README.md`, `src-tauri/icons/`), stage explicit paths only, typed bridge (`pnpm bindings`), build env vars, pre-push hook green before every push.
- main has another thread's uncommitted work. Do all work in your own git worktree off origin/main; never touch the main checkout's working tree.
- Deep modules (ADR 0003): the core owns state; UI only displays and asks. Secrets go in Worker secrets / GitHub secrets, never in the repo.
- Load the website skills AGENTS-global rules require for UI work (modern-web-guidance, ux-intent, refactoring-ui, web-ui-accessibility; site-structure for site pages).

## Decisions (settled with the owner — don't relitigate)

1. No CLI / AI-agent version.
2. Feedback: one form, no account. In app at Settings → Help & feedback, on usewaft.app (incl. /receive). Choices: "Something's broken" / "I have an idea" / "Other", free text, optional email for a reply. Failed-transfer error notices get a "Report this" action that opens the form prefilled with the error. No shake-to-report.
3. Diagnostics attached and shown in the form, each removable: app version, platform + OS version, connection method (direct / relay / LocalSend / Wormhole), recent error codes. Never file names, contact names, device keys, node IDs or IPs.
4. Crash reports ask first, all platforms: on crash save a local note; on next launch "Waft closed unexpectedly last time. Send a report?" showing exactly what's sent. Nothing sent silently. Play vitals is a bonus.
5. Anonymous daily count: no install ID, at most one per day, contains platform, app version, and yesterday's completed / failed transfer counts with method mix (direct/relay/LocalSend/Wormhole), and yesterday's total bytes sent, rounded to the nearest 10 MB, split direct vs relay. No per-file sizes, names, contacts, country. Worker never stores IPs. Consent: ask everyone once, after the first successful transfer, with a card: "Help keep Waft working? Send a tiny anonymous count once a day. Allow · No thanks · See what's sent". Nothing is sent before Allow. Settings has an "Anonymous usage counts" switch that shows the exact payload in plain words, explained simply and visually. No ping from the web app.
6. Backend: one Cloudflare Worker at api.usewaft.app in a new package `services/api` (separate from `site`). Handles feedback, crash reports, the daily count, the stats endpoint, and the done-email webhook. Storage: D1/KV/Analytics Engine as fits. Spam: per-network rate limit + length caps; Turnstile on the website form only.
7. Inbox: reports become issues in a new private repo `Today20092/waft-feedback` (fine-grained token scoped to issues on that repo only). Owner promotes good ones to the public `waft` repo with GitHub's Transfer issue; document that flow in `docs/feedback.md`, so moving to public at scale is a known path.
8. Done email: reporter emails live only in the Worker's store, never in issues. When an issue closes as completed (GitHub webhook → Worker), email the reporter once from feedback@usewaft.app ("what you asked for is in Waft X"), then delete the address. Use Cloudflare Email Sending; set up the domain yourself.
9. Public kanban board at usewaft.app/ideas, built from public `waft` issues by label: Heard → Planned → Building → Done, plus a collapsed "Not doing" list with one-line reasons. No voting. Seed an idea card "Faster relay (paid)".
10. Public live stats at usewaft.app/stats from the Worker, cached hourly: daily/weekly users per platform, transfers this week and total, data moved (GB) this week and total, relay share (transfers and GB), total downloads (GitHub release assets + Play), website visitors, GitHub stars. Play installs via the Play Developer Reporting API with a service account you create; if that API can't work, a hand-maintained number with a note.
11. Cloudflare Web Analytics on usewaft.app including /receive: verify it's on and collecting; enable it if not.
12. Defaults: core records recent error codes and daily counts and persists them itself; the Tauri shell does the HTTP send (add the smallest client needed); English strings in the existing i18n files.

## Ship order (one PR each, merge when CI is green)

1. `services/api` Worker + deployed + all services wired (repo, token, D1, Turnstile, email, webhook) + ADR "anonymous counts and feedback" + privacy policy rewrite (site/src/pages/privacy.astro: what the count and reports contain, consent, retention). Also commit the already-written `docs/research/sponsorship.md` from the main checkout (copy it into your worktree) and add `.github/FUNDING.yml` only if GitHub Sponsors is already enabled.
2. In-app feedback form, diagnostics, "Report this" on errors, ask-first crash reports (desktop + Android).
3. Daily count + consent card + Settings switch.
4. Site /ideas board and /stats page.
   Then: release per docs/releasing.md (version only via `node scripts/release.mjs set`), verify on PC and S25 (docs/android.md, scripts/android-debug.sh): submit a test report from each platform and the website and see the issue arrive; allow the count and see it on /stats; force a crash and see the prompt; close a test issue as completed and get the email. Update the Play Console Data safety form to match. Delete test issues afterwards.

## Final report

Links to the four PRs and the release; every service created and where its secret lives; what was verified on which device; anything that couldn't be done and why; build output size and what was cleaned up.

## Quality gate

Before merging each PR, run the `ponytail:ponytail-audit` skill (and `ponytail:ponytail-review` on the PR diff), fix every real finding, and re-run checks.
